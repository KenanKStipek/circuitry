"""The outline of a compiled document for the proof of its ``rules:`` (#1318):
``circuitry.rules`` knows steps, values and conditions, and this module knows what the
engine makes of them.

A condition is taken apart at its ``&&``, ``||`` and ``!``. A part that reads one value
(what a step gave, an input, what a loop goes through) is followed: for each way in which
all those parts can be answered, one such value is tried. A part that reads several of them
can turn out either way. What a part gives for a value, and what ``&&``, ``||`` and ``!``
make of two results, is asked of the engine's own evaluator.
"""

from __future__ import annotations

import json
import math
import re
from collections.abc import Callable, Iterable, Iterator, Mapping, Sequence, Sized
from dataclasses import dataclass, field, replace
from functools import cache, partial
from itertools import count, product
from math import prod
from os.path import commonprefix
from pathlib import Path
from typing import TYPE_CHECKING, Any, NamedTuple

from ..rules.outline import (
    UNKNOWN,
    UNSET,
    Answer,
    Condition,
    Effect,
    Given,
    Group,
    If,
    Length,
    Loop,
    Meta,
    Off,
    Open,
    Source,
)
from ..rules.outline import Step as StepOutline
from ..rules.outline import Use as UseOutline
from ..rules.rule import Rule
from . import cel_eval
from .conditional import ConditionalDefinition
from .document_text import Document
from .dynamic import DynamicDefinition, region_effect_names
from .expect import ExpectDef
from .interface_inputs import _matches_type, check_interface_inputs
from .loop import LoopDefinition, collection_at
from .outputs import normalize_outputs
from .prompt import PromptDefinition
from .reflector import ReflectorDefinition
from .report import ReportDefinition
from .tool import ToolDefinition, param_reference, require_allowed
from .use import UseDefinition
from .yield_effect import YieldDefinition

if TYPE_CHECKING:  # pragma: no cover - typing only
    from ..cli.library_sources import LibraryRegistry

__all__ = ["document_outline", "rule_of"]

#: A pass of a named loop, the document that a ``use`` runs, its inputs, what a loop goes
#: through, and the ``meta`` of a step, in the path of a cell.
_PASS, _CHILD, _INPUT, _ITEM, _META = "last", "()", "(input)", "(item)", "(meta)"
_MANY = 1_000_000
_ABSENT = object()
#: A number that no condition can read: the one that does so fails.
_TOO_LARGE = 2**70
_EITHER = frozenset({True, False})
_MOST_VALUES = 1000
#: A number that no condition compares with.
_SOME_NUMBER, _SOME_WHOLE = 0.123456789, 1_234_567
#: What is in a list of which only the length matters: the first that no condition knows.
_FILLED_WITH = (0.5, 7.5, _SOME_NUMBER)
#: Lists and texts of more aren't tried.
_LONGEST = 5000


# -- a CEL expression, taken apart ------------------------------------------------------

#: What a part or a whole can give: true, false, "other" for what is neither (a text
#: beside a ``&&``), or one of the words that ``cel_eval.outcome_before_a_run`` has.
_Results = frozenset[bool | str]
#: The number of a part, or a sign with its one or two sides.
_Tree = int | tuple[Any, ...]

#: A part whose value nobody knows, that can be read, and any other one.
_UNSURE: _Results = frozenset({True, False, "unset", "fails", "other"})
_ANYTHING: _Results = _UNSURE | {"raises"}
#: Where the value of a cell goes in the text of a question.
_HERE = "\x01"
_ROOTS = ("state", "value", "meta")


_WORDS = re.compile(
    r"""[rR]?\"{3}.*?\"{3}|[rR]?'{3}.*?'{3}|[rR]"[^"]*"|[rR]'[^']*'|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|\b(?:true|false)\b""",
    re.DOTALL,
)


@dataclass(frozen=True)
class _Read:
    """A path in an expression, and where it is there."""

    path: tuple[str, ...]
    start: int
    end: int


@dataclass(frozen=True)
class _Asks:
    """What has to be tried to get every answer that a part can give, whatever the
    value is that it reads."""

    literals: tuple[Any, ...] = ()
    numbers: tuple[float, ...] = ()
    sizes: tuple[int, ...] = ()
    #: These are all. Otherwise another value can give another answer.
    is_all: bool = True


@dataclass(frozen=True)
class _Part:
    """One part of an expression between its ``&&``, ``||`` and ``!``."""

    text: str
    start: int
    reads: tuple[_Read, ...]
    asks: _Asks
    #: What it always gives, if it reads nothing.
    always: bool | str | None = None


@cache
def _of_sides(sign: str, *sides: bool | str) -> bool | str:
    """What ``&&``, ``||`` or ``!`` makes of these results."""
    texts = ["(1/0 == 1)" if side == "fails" else f"state.a{n}" for n, side in enumerate(sides)]
    there = {
        f"a{n}": side for n, side in enumerate(sides) if isinstance(side, bool) or side == "other"
    }
    expr = f"!{texts[0]}" if sign == "!" else f"{texts[0]} {sign} {texts[1]}"
    return cel_eval.outcome_before_a_run(expr, there)


def _reads(node: Any, bound: frozenset[str] = frozenset()) -> Iterator[_Read]:
    """Every path in *node* that begins at one of the names that a condition has."""
    chain = cel_eval._dotted_chain(node)
    if chain is not None:
        if chain[0] in _ROOTS and chain[0] not in bound:
            yield _Read(tuple(chain), node.meta.start_pos, node.meta.end_pos)
        return
    parts = list(getattr(node, "children", ()))
    if getattr(node, "data", "") == "member_dot_arg" and len(parts) > 2:
        args = parts[2].children
        if str(parts[1]) in cel_eval.LIST_MACROS and len(args) == 2:
            yield from _reads(parts[0], bound)
            name = cel_eval._dotted_chain(cel_eval.inner_node(args[0])) or [""]
            yield from _reads(args[1], bound | {name[0]})
            return
    for part in parts:
        yield from _reads(part, bound)


class _Expression:
    """An expression as its parts, and how their results are put together."""

    def __init__(self, expr: str) -> None:
        self.expr = expr
        self.parts: list[_Part] = []
        # The parser doesn't say where `true` and `false` are, so numbers as long as they
        # are take their places.
        masked = _WORDS.sub(lambda found: {"true": "1111", "false": "11111"}.get(found[0], found[0]), expr)
        self.ast = cel_eval.inner_node(cel_eval._compile(masked).runner.ast)
        if any("BOOL" in each.children[0].type for each in self.ast.find_data("literal")):
            self.parts.append(_Part(expr, 0, (_Read(("state",), 0, 0),), _Asks(is_all=False)))
            self.tree: _Tree = 0
        else:
            self.tree = self._tree(self.ast)

    def _tree(self, node: Any) -> _Tree:
        node = cel_eval.inner_node(node)
        kind = str(getattr(node, "data", ""))
        inner = getattr(node, "children", [])
        if kind in ("conditionalor", "conditionaland") and len(inner) == 2:
            sign = "||" if kind == "conditionalor" else "&&"
            return sign, self._tree(inner[0]), self._tree(inner[1])
        if kind == "unary" and len(inner) == 2 and str(inner[0].data) == "unary_not":
            return "!", self._tree(inner[1])
        reads = tuple(_reads(node))
        text, always = self._text(node), None
        if not reads:
            always = cel_eval.outcome_before_a_run(text, {}, is_side=node is not self.ast)
        asks = self._asks(node, kind, inner) if len(reads) == 1 else None
        if asks is None:
            words = [self._text(each) for each in node.find_data("literal")] if reads else []
            tried = tuple(cel_eval.evaluate_cel_names(each, {}) for each in words if each[:1] not in "bB")
            asks = _Asks(tried, is_all=False)
        self.parts.append(_Part(text, node.meta.start_pos, reads, asks, always))
        return len(self.parts) - 1

    def _text(self, node: Any) -> str:
        return self.expr[node.meta.start_pos : node.meta.end_pos]

    def _asks(self, node: Any, kind: str, inner: Any) -> _Asks | None:
        """What a part asks that reads one path. None for what nobody can list."""
        if self._read_by(node) is not None:
            return _Asks(numbers=(0,))
        if kind == "ident_arg" and str(inner[0]) == "has":
            return _Asks()
        if self._read_by(node, "size") is not None:
            return _Asks(sizes=(0,))
        if kind != "relation" or len(inner) != 2:
            return None
        sign = str(inner[0].data).removeprefix("relation_")
        sides = [inner[0].children[0], inner[1]]
        if next(_reads(sides[1]), None) is not None:
            sides.reverse()
            if sign == "in":
                return None
        by_size = self._read_by(sides[0], "size") is not None
        if not by_size and self._read_by(sides[0]) is None:
            return None
        try:
            other = cel_eval.evaluate_cel_names(self._text(sides[1]), {})
        except cel_eval.CelError:
            return None
        is_number = isinstance(other, (int, float)) and not isinstance(other, bool)
        if by_size:
            fits = is_number and abs(other) < _LONGEST and sign != "in"
            return _Asks(sizes=(int(other),)) if fits else None
        if sign in ("eq", "ne"):
            return _Asks((other,))
        if sign == "in":
            return _Asks(tuple(other)) if isinstance(other, list) else None
        return _Asks(numbers=(other,)) if is_number else None

    @staticmethod
    def _read_by(node: Any, function: str = "") -> list[str] | None:
        """The path that *node* is, or whose size it is."""
        node = cel_eval.inner_node(node)
        kind, inner = str(getattr(node, "data", "")), getattr(node, "children", [])
        if not function:
            return cel_eval._dotted_chain(node)
        if kind == "ident_arg" and str(inner[0]) == function and len(inner) == 2:
            return cel_eval._dotted_chain(cel_eval.inner_node(inner[1]))
        if kind == "member_dot_arg" and str(inner[1]) == function and len(inner) == 2:
            return cel_eval._dotted_chain(cel_eval.inner_node(inner[0]))
        return None

    @property
    def is_question(self) -> bool:
        """Whether it gives true or false, if it gives anything."""
        kind, inner = str(getattr(self.ast, "data", "")), getattr(self.ast, "children", [])
        is_sign = kind in ("relation", "conditionalor", "conditionaland") and len(inner) == 2
        is_not = kind == "unary" and len(inner) == 2 and str(inner[0].data) == "unary_not"
        return is_sign or is_not or (kind == "ident_arg" and str(inner[0]) == "has")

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


# -- values -----------------------------------------------------------------------------


@dataclass(frozen=True)
class _Question:
    """A part of a condition that reads one value, or fields in it."""

    #: What the value is bound as: "state" in an ``if`` or a ``while``, where null counts
    #: as not there, "value" in an ``expect``, where it is a value, "expect" for what that
    #: reads in the state, where null is a value too, or "when". That one is as "value", but
    #: the engine never asks it, and a number too large for it is a number all the same.
    root: str
    #: The part, with ``_HERE`` for the value.
    text: str
    reads: tuple[tuple[str, ...], ...] = ((),)
    #: Whether it stands beside a sign, where only true and false count.
    is_side: bool = False
    #: Of a loop over the list there: whether it has more things than this.
    more_than: int | None = None

    def answer(self, value: Any) -> bool | str:
        if self.more_than is not None:
            return len(collection_at(".".join(self.reads[0]), value)[0]) > self.more_than
        if self.root in ("value", "when"):
            value = _as_decimal(value) if self.root == "when" else value
            text = self.text.replace(_HERE, "value")
            return cel_eval.outcome_before_a_run(text, None, {"value": value}, self.is_side)
        there = {} if value is _ABSENT else {"step": {"value": value}}
        text = self.text.replace(_HERE, "state.step.value")
        if self.root == "expect":
            return cel_eval.outcome_before_a_run(text, None, {"state": there}, self.is_side)
        return cel_eval.outcome_before_a_run(text, there, is_side=self.is_side)

    @property
    def fields(self) -> tuple[str, ...]:
        """Where all that it reads is."""
        return tuple(commonprefix([list(read) for read in self.reads]))


@dataclass(frozen=True, eq=False)
class _Assumed:
    """Some value that gives these answers, if there is one: nobody can list all the
    values that a text can have, such as for ``startsWith``."""

    #: It answers as this one what isn't in *says*.
    like: Any
    says: Mapping[tuple[str, str], bool | str]

    @property
    def is_odd(self) -> bool:
        """Whether a question fails for it."""
        return any(said not in (True, False) for said in self.says.values())

    def answer(self, question: _Question) -> bool | str | None:
        said = self.says.get((question.text, question.root))
        if said in ("truthy", "falsy"):
            return "other" if question.is_side else said == "truthy"
        return said


_SAYS = (True, False, "fails", "raises", "truthy", "falsy")


@dataclass
class _Cell:
    """A value that a condition of the document reads: what a step gives, an input, or
    what a loop goes through."""

    number: int
    path: tuple[str, ...] = ()
    questions: dict[_Question, _Asks] = field(default_factory=dict)
    values: list[Any] = field(default_factory=list)
    is_followed: bool = True
    #: What each step that leaves a value there can give, and whether every condition can
    #: read that, whatever it is: no number is too large.
    limits: dict[int, tuple[Callable[[Any], bool], bool]] = field(default_factory=dict)
    #: The loops over it, or over a list in it.
    loops: set[int] = field(default_factory=set)
    #: Whether a step leaves only some values there with which the run goes on, or nothing.
    has_limits: bool = False
    #: Whether the tool ``cel`` has read it.
    is_from_cel: bool = False
    _candidates: dict[Any, list[Any]] = field(default_factory=dict)
    _known: dict[Any, int] = field(default_factory=dict)
    _said: dict[tuple[_Question, str], bool | str] = field(default_factory=dict)

    def is_odd(self, value: Any) -> bool:
        """Whether nobody can say that there is such a value: a question fails for it that
        fails for none that there is for sure, or it has something in it that no condition can
        read, and one has, or a loop goes through it."""
        if isinstance(value, _Assumed):
            return value.is_odd
        return (bool(self.loops) or self.is_from_cel) and _is_too_large(value)

    def allows(self, value: Any) -> bool:
        return not self.limits or any(can_be(value) for can_be, _ in self.limits.values())

    @property
    def is_looked_into(self) -> bool:
        """Whether it is asked about more than how long a list is."""
        return any(
            not asks.is_all or any(it for it in asks.literals if isinstance(it, (list, dict)))
            for asks in self.questions.values()
        )

    @property
    def is_readable(self) -> bool:
        return bool(self.limits) and all(readable for _, readable in self.limits.values())

    def answer(self, question: _Question, value: Any) -> bool | str:
        if isinstance(value, _Assumed):
            said = value.answer(question)
            if said is not None:
                return said
            value = value.like
        key = (question, repr(value))
        if key not in self._said:
            self._said[key] = question.answer(value)
        return self._said[key]

    def answers(self, value: Any, below: tuple[str, ...] = ()) -> tuple[Any, ...]:
        return tuple(
            self.answer(question, value)
            for question in self.questions
            if question.fields[: len(below)] == below
        )

    def every_answer(self, question: _Question, sure: bool) -> _Results:
        """What it can say, whatever the value is, also if there is none. *sure*: of one that
        a step gives."""
        if not self.is_followed:
            return _EITHER if sure else _UNSURE if self.is_readable else _ANYTHING
        # (The options of a question aren't among the candidates, which are of every kind.)
        values = self.values if sure else [*self.candidates(), *self.values, _ABSENT]
        found = frozenset(
            self.answer(question, value)
            for value in values
            if not (sure and isinstance(value, _Assumed))
        )
        return found - {"raises"} if self.is_readable else found

    def kind_of(self, value: Any) -> int:
        """The number of the values that every question answers like *value*."""
        answers = self.answers(value)
        if answers not in self._known:
            self._known[answers] = len(self.values)
            self.values.append(value)
        return self._known[answers]

    def start_again(self) -> None:
        self.values.clear()
        self._known.clear()
        self._candidates.clear()

    def candidates(self, can_be: Callable[[Any], bool] | None = None) -> list[Any]:
        """A value of each kind that can matter, those first that there are; for a step that
        gives only some values, of each kind that there is among these."""
        if can_be not in self._candidates:
            found = self.kinds((), can_be=can_be or self.allows)
            found = None if found is None else self.with_assumed(found)
            self.is_followed = self.is_followed and found is not None
            self._candidates[can_be] = [None] if found is None else found
        return self._candidates[can_be]

    def with_assumed(self, found: list[Any]) -> list[Any] | None:
        """*found*, and for the questions whose answers can't be listed every way in which
        they can be answered."""
        open_ones: dict[str, _Question] = {}
        for question, asks in self.questions.items():
            if not asks.is_all:
                open_ones.setdefault(question.text, question)
        if not open_ones:
            return found
        #: Of the values that all other questions answer alike, one.
        alike: dict[tuple[Any, ...], Any] = {}
        for value in found:
            listed = tuple(self.answer(q, value) for q, asks in self.questions.items() if asks.is_all)
            if not any(self._is_literal(value, question) for question in open_ones.values()):
                alike.setdefault(listed, value)
        ways: list[list[dict[tuple[str, str], bool | str]]] = []
        for text, question in open_ones.items():
            says = [said for said in _SAYS if said != "raises" or not self.is_readable]
            # Of several that it reads, one can be null, or not there.
            in_state = (*says, "unset") if len(question.reads) > 1 else (None,)
            ways.append([
                {
                    (text, "state"): one or said, (text, "value"): said, (text, "expect"): said,
                    (text, "when"): by_rule,
                }
                for said in says
                for one in in_state
                for by_rule in (_SAYS if said == "raises" else (said,)) if by_rule != "raises"
            ])  # fmt: skip
        if len(alike) * prod(len(way) for way in ways) > _MOST_VALUES:
            return None
        known = {self.answers(value) for value in found}
        more = []
        for like in alike.values():
            for chosen in product(*ways):
                one = _Assumed(like, {key: said for way in chosen for key, said in way.items()})
                if (answers := self.answers(one)) not in known:
                    known.add(answers)
                    more.append(one)
        return [*found, *more]

    def _is_literal(self, value: Any, question: _Question) -> bool:
        """Whether what *question* reads in *value* is a text that another question
        knows: then there is only this one."""
        read = value
        for name in question.fields:
            read = read.get(name) if isinstance(read, dict) else None
        return len(question.reads) == 1 and isinstance(read, str) and any(
            asks.is_all and read in asks.literals and other.reads == question.reads
            for other, asks in self.questions.items()
        )  # fmt: skip

    def kinds(
        self, at: tuple[str, ...], schema: Any = None, can_be: Callable[[Any], bool] | None = None
    ) -> list[Any] | None:
        """What there can be in the field *at*, whose *schema* may say of which type it is:
        one value for each way in which the questions about it, and about what is in it, can
        be answered. None if there are too many."""
        schema = schema if isinstance(schema, Mapping) else {}
        fields = schema.get("properties")
        fields = fields if isinstance(fields, Mapping) else {}
        asked = [asks for question, asks in self.questions.items() if at in question.reads]
        inside = dict.fromkeys(
            read[len(at)]
            for question in self.questions
            for read in question.reads
            if len(read) > len(at) and read[: len(at)] == at
        )
        literals = [it for asks in asked for it in asks.literals]
        # Of each type, something that is none of the literals, and is in none of them.
        taken = [*literals, *(one for it in literals if isinstance(it, (list, dict)) for one in it)]
        text = next(it for it in ("another text" + "!" * n for n in count()) if it not in taken)
        number = next(it for it in (*_FILLED_WITH, *_more_than(taken, 0.5)) if it not in taken)
        whole_number = next(it for it in _more_than(taken, _SOME_WHOLE) if it not in taken)
        same = [one for it in literals if _is_number(it) for one in (float(it), int(it)) if one == it]
        if any(isinstance(it, bool) for it in literals):
            same += [0, 1, 0.0, 1.0]  # For `in`, they are the same as false and true.
        found = [*literals, *same, text, number, whole_number, True, False, None, [], {}, _TOO_LARGE]
        if any(isinstance(it, list) for it in literals):
            found.append([number])
        numbers = {it for asks in asked for it in asks.numbers}
        sizes = {max(0, it + near) for asks in asked for it in asks.sizes for near in (-1, 0, 1)}
        limits = [it for name in ("minimum", "maximum") if _is_number(it := schema.get(name))]
        if numbers or limits:
            found += _around({*numbers, *limits, *(it for it in literals if _is_number(it))})
        if numbers or sizes or any(not asks.is_all for asks in asked):
            sizes |= {0, 1}
        lengths = [schema.get(name) for name in ("minItems", "maxItems")]
        sizes |= {it for it in lengths if isinstance(it, int) and 0 < it < _LONGEST}
        for size in sizes:
            texts = (chr(ord("x") + n) * size for n in count())
            found.append(next(it for it in texts if it not in literals or not size))
            found.append([number] * size)
        maps: list[dict[str, Any]] = [{}]
        for name in inside:
            values = self.kinds((*at, name), fields.get(name))
            if values is None or len(maps) * (len(values) + 1) > _MOST_VALUES:
                return None
            maps = [
                one if value is _ABSENT else {**one, name: value}
                for one in maps
                for value in ((_ABSENT, *values) if name not in schema.get("required", ()) else values)
            ]
        found += maps
        of_each = schema.get("items")
        if isinstance(of_each, Mapping) and isinstance(of_each.get("enum"), list):
            found += [of_each["enum"], *([it] for it in of_each["enum"])]
        if any(isinstance(it, dict) for it in literals):
            found += [{**one, text: 0} for one in maps]
        for size in sizes:
            found += [
                {**one, **{f"{text} {n}": 0 for n in range(size - len(one))}}
                for one in maps if len(one) < size
            ]  # fmt: skip
        if asked:  # In a field that nobody asks for, it is read with the whole.
            found += [[_TOO_LARGE], *({**one, text: _TOO_LARGE} for one in maps)]
        kinds: dict[Any, Any] = {}
        only = [schema["const"]] if "const" in schema else schema.get("enum")
        if isinstance(only, list):
            found = [*only, *(one for it in only if _is_number(it) for one in (float(it), int(it)) if one == it)]
        found = [value for value in found if _is_of(schema, value) and (can_be is None or can_be(value))]
        for value in found:
            whole = value
            for name in reversed(at):
                whole = {name: whole}
            kinds.setdefault(self.answers(whole, at), value)
        return list(kinds.values())


def _more_than(taken: Sized, first: float) -> Iterator[float]:
    """One more number than there are in *taken*."""
    return (first + n for n in range(len(taken) + 1))


def _is_too_large(value: Any) -> bool:
    """Whether there is a number in *value* that no condition can read."""
    inner = value.values() if isinstance(value, dict) else value if isinstance(value, list) else ()
    return value == _TOO_LARGE or any(map(_is_too_large, inner))


def _as_decimal(value: Any) -> Any:
    """*value*, where a whole number that is too large for CEL is a decimal one."""
    if isinstance(value, dict):
        return {name: _as_decimal(one) for name, one in value.items()}
    if isinstance(value, list):
        return [_as_decimal(one) for one in value]
    is_large = isinstance(value, int) and not -(2**63) <= value < 2**63
    return float(value) if is_large and abs(value) < 2**1000 else value


def _is_number(value: Any) -> bool:
    return isinstance(value, (int, float)) and not isinstance(value, bool) and abs(value) < 2**62


def _around(numbers: set[Any]) -> list[Any]:
    """Each of *numbers*, and one before, between and after them, as a whole number and
    as a decimal one."""
    found: list[Any] = [math.nan]
    line = sorted({*numbers, 0})
    for before, after in zip([None, *line], [*line, None], strict=True):
        if before is None:
            found += [math.floor(after) - 1, math.floor(after) - 1.5]
        elif after is None:
            found += [math.floor(before) + 1, math.floor(before) + 1.5]
        else:
            whole = math.floor(before) + 1
            found += [(before + after) / 2, *([whole] if whole < after else [])]
        if after is not None:
            found += [after, float(after), *([int(after)] if after == int(after) else [])]
    return found


# -- the document ---------------------------------------------------------------------


class _Item(NamedTuple):
    """What a loop goes through: the name that it has there, its cell, the list that it is
    from, also as it is written out, and what it can be."""

    name: str
    cell: tuple[str, ...]
    source: Source
    written: list[Any] | None
    schema: Any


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
    #: What loops go through there, innermost first.
    items: tuple[_Item, ...] = ()
    #: The ``interface.inputs`` of the document, and for one that a ``use`` runs what its
    #: inputs are, as far as that is written there, and of what the others are made.
    declared: Mapping[str, Any] = field(default_factory=dict)
    fixed: Mapping[str, Any] | None = None
    made_of: Mapping[str, tuple[Source, ...]] = field(default_factory=dict)
    #: What each input can be, as far as that is known: see ``_Builder._range``.
    ranges: Mapping[str, Any] = field(default_factory=dict)
    #: The path of the cells of the document.
    document: tuple[str, ...] = ()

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
        #: What the value in a cell is made of, by its number and the field in it ("" for all
        #: of it): also what stands behind that, to the first one. Empty for a step that says
        #: something new.
        self.made_of: dict[Source, dict[str, set[Source]]] = {}
        #: What the steps can leave in a cell: see ``_range``. As the last time has found it,
        #: and as this time does.
        self.ranges: dict[int, Any] = {}
        self._ranges: dict[int, Any] = {}
        #: The cells of which that has no end: a loop puts what is there into itself.
        self._endless: set[int] = set()
        self._children: dict[Any, Any] = {}
        self._expressions: dict[str, _Expression] = {}
        complexity = (runtime or {}).get("complexity")
        plans = complexity.get("decomposition") if isinstance(complexity, Mapping) else None
        self.prompts_can_plan = bool(isinstance(plans, Mapping) and plans.get("enabled"))
        #: How often a prompt without ``retries`` of its own is tried. None for a setting
        #: that is no number: each such prompt then fails, whatever its ``on_error`` says.
        self.prompt_attempts: int | None = None
        try:
            self.prompt_attempts = int((runtime or {}).get("default_prompt_retries", 1))
        except (TypeError, ValueError, OverflowError):
            pass

    # -- values

    def expression(self, expr: str) -> _Expression:
        if expr not in self._expressions:
            self._expressions[expr] = _Expression(expr)
        return self._expressions[expr]

    def cell(self, path: tuple[str, ...]) -> _Cell:
        return self.cells.setdefault(path, _Cell(len(self.cells), path))

    def _locate(self, path: tuple[str, ...], place: _Place) -> tuple[_Cell, tuple[str, ...]] | None:
        """The cell that *path*, as it is in an expression, reads at *place*, and
        the field in it. None if that can't be told for sure."""
        if path[:2] != ("state", "prime"):
            return self._outside(path[1:], place) if path[:1] == ("state",) else None
        at = next((n for n in range(3, len(path)) if path[n] in ("value", "meta")), None)
        if at is None:
            return None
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
        if cell is not None and path[at] == "meta":
            cell = self.cell((*whole, _META))
        return None if cell is None else (cell, fields)

    def _outside(self, path: tuple[str, ...], place: _Place) -> tuple[_Cell, tuple[str, ...]] | None:
        """The same for an input, and for what a loop goes through."""
        names = [each.name for each in place.items]
        if not path or any(at[-1] == path[0] for at in (*self.cells, *self.containers)):
            return None  # A step of that name can stand before it.
        if path[0] in names:
            return self.cell(place.items[names.index(path[0])].cell), path[1:]
        if path[0] != "input" or len(path) < 2:
            return None
        cell = self.cell((*place.document, _INPUT, path[1]))
        kind = (place.declared.get(path[1]) or {}).get("type")
        if isinstance(kind, str):
            cell.limits[0] = lambda value: _matches_type(value, kind), kind in ("string", "boolean")
        return cell, path[2:]

    def _find(self, path: tuple[str, ...], place: _Place) -> tuple[_Cell, tuple[str, ...]] | None:
        found = self._locate(path, place)
        return found if found is not None and found[0].is_followed else None

    def _source(self, path: tuple[str, ...], place: _Place) -> Source:
        """What *path* reads, for two conditions that read the same. None for what nobody
        follows: how a loop went, what an `if` has chosen, what is in `state.runtime`."""
        found = self._locate(path, place)
        return None if found is None else found[0].number

    def _origins(self, path: tuple[str, ...], place: _Place) -> tuple[Source, ...]:
        """What *path* reads, and what that is made of, to the first one."""
        found = self._locate(path, place)
        if found is None:
            return (None,)
        cell, fields = found
        if cell.path[-1] == _ITEM:
            # What its list is made of, the loop has asked: see `made_of` there.
            source = next(each for each in place.items if each.cell == cell.path).source
            return cell.number, ("item", source)
        if cell.path[-2:-1] == (_INPUT,) and place.fixed is not None:
            return cell.number, *place.made_of.get(cell.path[-1], ())
        behind = self.made_of.get(cell.number, {})
        names = [*fields[:1], ""] if fields and fields[0] in behind else list(behind)
        return cell.number, *(it for name in names for it in behind.get(name, ()))

    def _is_made_of(self, cell: _Cell, sources: Iterable[Source], name: str = "") -> None:
        """A step leaves something in *cell* that is made of these, or in its field *name*."""
        there = self.made_of.setdefault(cell.number, {}).setdefault(name, set())
        there.update(each for each in sources if each != cell.number)

    def _can_be(self, cell: _Cell, schema: Any) -> None:
        """A step leaves any value in *cell* that *schema* allows. None: nobody knows which."""
        schema = _as_keys(schema)
        if _has_no_end(schema):
            self._endless.add(cell.number)
        is_same = self._ranges.get(cell.number, schema) == schema
        self._ranges[cell.number] = schema if is_same and cell.number not in self._endless else None

    def _range(self, path: tuple[str, ...], place: _Place) -> Any:
        """What can be at *path*, as a JSON schema: each value that it allows. None if nobody
        knows."""
        found = self._locate(path, place)
        if found is None:
            return None
        cell, fields = found
        if cell.path[-1] == _ITEM:
            schema = next(each for each in place.items if each.cell == cell.path).schema
        elif cell.path[-2:-1] == (_INPUT,):
            schema = place.ranges.get(cell.path[-1], {} if place.fixed is None else None)
        else:
            schema = self.ranges.get(cell.number)
        return _field_of(schema, fields)

    def _passed_on(self, value: Any, place: _Place) -> tuple[tuple[Source, ...], Any]:
        """Of what a template, or an input of a ``use``, is made, and what can come of it. It is
        known for one that only passes something on."""
        from .use import reference_as, reference_path

        path = reference_path(value)
        is_text = path is None
        if path is None and isinstance(value, str) and (tag := _ONE_TAG.fullmatch(value)):
            path = tag[1]
        if path is None:
            return (None,), None
        where = ("state", *path.split("."))
        # As JSON, it is a text that not each text can be.
        schema = None if reference_as(value) is not None else self._range(where, place)
        return self._origins(where, place), _as_type(schema, "string") if is_text else schema

    def _worked_out(self, effect: ToolDefinition, place: _Place) -> tuple[tuple[Source, ...], Any]:
        """The same for a tool that gives the same each time for the same. It is known for
        what is at a path, and for the JSON in a text that can be any."""
        params = effect.params or {}
        if effect.params_json:
            return (None,), None
        if effect.provider == "cel" and isinstance(expr := params.get("expr"), str) and "{{" not in expr:
            parts = self.expression(expr).parts
            reads = [read for part in parts for read in part.reads]
            if len(reads) == 1 and expr.strip() == ".".join(reads[0].path):
                schema = None if "schema" in params else self._range(reads[0].path, place)
                return self._origins(reads[0].path, place), schema
        if effect.provider == "json" and params.get("mode") == "parse":
            guess, schema = self._passed_on(params.get("input"), place)
            if _as_type(schema, "string") == {"type": "string"}:
                return guess, {}
        return (None,), None

    def _works_with(self, effect: ToolDefinition, place: _Place) -> tuple[Source, ...]:
        """All that is known of what a tool gets, and of what that is made."""
        params = effect.params or {}
        found: list[Source] = []
        todo: list[Any] = list(params.values())
        expr = params.get("expr")
        if effect.provider == "cel" and isinstance(expr, str) and "{{" not in expr:
            paths = [read.path for part in self.expression(expr).parts for read in part.reads]
            if expr.strip() == ".".join(paths[0] if paths else ()) and not params.get("strict"):
                return ()  # It gives what is there, or null.
            found += [it for path in paths for it in self._origins(path, place)]
        while todo:
            value = todo.pop()
            if (reference := param_reference(value)) is not None:
                found += self._origins(("state", *reference.path.split(".")), place)
            elif isinstance(value, (Mapping, list, tuple)):
                todo += value.values() if isinstance(value, Mapping) else value
            elif isinstance(value, str) and "{{" in value:
                tags = [tag[1].split(".") for tag in _ONE_TAG.finditer(value)]
                found += [it for tag in tags for it in self._origins(("state", *tag), place)]
        return tuple(dict.fromkeys(it for it in found if it is not None))

    def _in_range(
        self, cell: _Cell, schema: Any, guess: tuple[Source, ...], can_be: Callable[[Any], bool],
        expect: ExpectDef | None = None,
    ) -> tuple[Answer, ...]:  # fmt: skip
        """The answers of a step that passes something on, which is made of *guess*: sure are
        those that *schema* allows."""
        made = _never if schema is None else _maker(schema)
        return self._that_fit(cell, schema, made, expect, guess, can_be)

    def _not_followed(self, path: tuple[str, ...], place: _Place) -> _Results:
        """What a part can give that reads *path*, of whose value nothing is known."""
        if path[:1] != ("state",):
            return _ANYTHING
        readable = False
        if path[1:2] in (("iter",), ("runtime",)):
            readable = True
        elif "meta" in path[3:]:
            readable = path[path.index("meta", 3) + 1 :][:1] != ("raw",)
        elif path[1:2] == ("prime",) and "value" in path[3:]:
            name = path[path.index("value", 3) - 1]
            same = [at for at in (*self.cells, *self.containers) if at[-1] == name]
            readable = bool(same) and all(
                at in self.cells and self.cells[at].is_readable for at in same
            )
        return _UNSURE if readable else _ANYTHING

    def _given(self, cell: _Cell, place: _Place) -> Given | None:
        """What an input can be, or what a loop goes through. None for the cell of a step."""
        guess: tuple[Source, ...] = ()
        sure: list[Any] = []
        name, values = cell.path[-1], cell.candidates()
        if name == _ITEM:
            shown, _, source, written, schema = next(each for each in place.items if each.cell == cell.path)
            guess = (("item", source),)
            if any(one.number == source and one.is_looked_into for one in self.cells.values()):
                guess = (*guess, source)  # What is known of the list can say what is in it.
            if written is None:
                sure = self._sure(cell, schema, values)
            else:  # Which of them it is, only a list of one says.
                values, sure = written, written if len(written) == 1 else []
        elif cell.path[-2:-1] == (_INPUT,):
            shown = f"input.{name}"
            declared = place.declared.get(name) or {}
            is_open = "default" not in declared and not declared.get("required")
            if place.fixed is None:
                values = sure = [*values, _ABSENT] if is_open else values
            else:
                shown = f"{place.document[-2]}: {shown}"
                if name in place.fixed:
                    values = sure = [place.fixed[name]]
                elif name not in place.made_of and is_open:
                    values = sure = [_ABSENT]
                else:
                    guess = place.made_of.get(name, (None,))
                    sure = self._sure(cell, place.ranges.get(name), values)
                    values = [*values, _ABSENT] if is_open else values
        else:
            return None
        found: dict[int, Answer] = {}
        for value, by in (*((it, guess) for it in sure), *((it, (None,)) for it in values)) if cell.is_followed else ():
            said = "isn't there" if value is _ABSENT else f"is {_in_words(value, cell)}"
            number = cell.kind_of(value)
            is_assumed = isinstance(value, _Assumed)
            own = (*by, None) if cell.is_odd(value) else by
            found.setdefault(number, Answer(number, said, guess=own, is_assumed=is_assumed))
        return Given(cell.number, shown, tuple(found.values()))

    @staticmethod
    def _sure(cell: _Cell, schema: Any, values: list[Any]) -> list[Any]:
        """Something of each kind that *schema* allows, of what can be in *cell*."""
        if schema is None or not cell.is_followed:
            return []
        if _is_free(schema):
            return [it for it in values if isinstance(it, _Assumed) or _is_of(schema, it)]
        found, made = cell.kinds((), schema), _maker(schema)
        if found is not None and _ONLY_FIELDS.issuperset(schema) and all(
            _is_free(one) for one in (schema.get("properties") or {}).values()
        ):  # fmt: skip
            found = cell.with_assumed(found)
        whole = (one if isinstance(one, _Assumed) else made(one) for one in found or ())
        return [one for one in whole if one is not _ABSENT]

    def _question_of(
        self, part: _Part, place: _Place, is_side: bool, root: str = "state", own: _Cell | None = None
    ) -> tuple[_Cell, _Question] | None:
        """What a part of a condition asks, if it reads one cell. *own*: of the step that
        asks, which has only its new ``value`` there, and nobody knows what was before."""
        if own is not None and part.reads and all(read.path[0] == "value" for read in part.reads):
            return (own, _question_about_value(part, "value", is_side)) if own.is_followed else None
        found = [self._find(read.path, place) for read in part.reads]
        cells = {one[0].number if one else None for one in found}
        if len(cells) != 1 or found[0] is None or found[0][0] is own:
            return None
        text, reads = part.text, []
        for read, one in reversed(list(zip(part.reads, found, strict=True))):
            assert one is not None
            reads.append(one[1])
            text = _replaced(text, part, read, one[1])
        return found[0][0], _Question(root, text, tuple(reads[::-1]), is_side)

    def _unfollowed(self, path: tuple[str, ...], place: _Place, own: _Cell | None) -> tuple[Source, ...]:
        """What a part of a condition goes by that reads *path* and isn't followed."""
        if own is not None and path[0] != "state":
            return (own.number,)
        number = None if own is None else own.number
        found = self._origins(path, place)
        if not _is_free(self._range(path, place)):
            found = (*found, None)  # Nobody has looked whether it has such a value.
        return tuple(None if it == number else it for it in found)

    def condition(
        self, expr: str, strict: bool, place: _Place,
        own: _Cell | None = None, root: str = "state", unset: str = "no",
    ) -> Condition:  # fmt: skip
        """*own*: the cell of the step that asks it. *root*: as in a question. *unset*: what
        comes of it if something isn't there."""
        expression = self.expression(expr)
        is_side = not isinstance(expression.tree, int)
        #: For each part what it can give, or where it reads it.
        read: list[_Results | tuple[_Cell, _Question]] = []
        cells: dict[int, _Cell] = {}
        weights: dict[int, int] = {}
        guesses: list[Source] = []
        for part in expression.parts:
            if part.always is not None:
                read.append(frozenset({part.always}))
                continue
            found = self._question_of(part, place, is_side, root, own)
            if found is None:
                each = [self._not_followed(one.path, place) for one in part.reads]
                read.append(frozenset().union(*each))
                guesses += dict.fromkeys(
                    it for one in part.reads for it in self._unfollowed(one.path, place, own)
                )
                continue
            cell, question = found
            cell.questions.setdefault(question, part.asks)
            read.append((cell, question))
            cells[cell.number] = cell
            weights[cell.number] = weights.get(cell.number, 0) + 1

        def outcomes(values: tuple[int, ...], sure: bool) -> frozenset[str]:
            now = dict(zip(cells, values, strict=True))
            parts: list[_Results] = []
            for known in read:
                if isinstance(known, frozenset):
                    parts.append(_EITHER if sure and len(known) > 1 else known)
                    continue
                cell, question = known
                value = now[cell.number]
                if value == UNKNOWN or not cell.is_followed:
                    parts.append(cell.every_answer(question, sure))
                else:
                    there = _ABSENT if value == UNSET else cell.values[value]
                    parts.append(frozenset({cell.answer(question, there)}))
            as_word = {True: "yes", False: "no", "unset": "fails" if strict else unset}
            return frozenset(as_word.get(each, "fails") for each in expression.results(parts))

        seen: dict[tuple[tuple[int, ...], bool], frozenset[str]] = {}

        def remembered(values: tuple[int, ...], sure: bool = False) -> frozenset[str]:
            if (values, sure) not in seen:
                seen[values, sure] = outcomes(values, sure)
            return seen[values, sure]

        given = (self._given(cell, place) for cell in cells.values())
        paths = {read.path for part in expression.parts for read in part.reads}
        sources = {it for path in paths if path[0] == "state" for it in self._origins(path, place)}
        return Condition(
            False, tuple(cells), remembered, tuple(weights.values()), tuple(guesses),
            tuple(one for one in given if one is not None),
            frozenset(sources if own is None else {*sources, own.number}),
        )  # fmt: skip

    def _about_value(self, expr: str, root: str) -> Iterator[tuple[_Part, _Question | None]]:
        """The parts of an ``expect`` or a ``when``, with the question if it is only
        about ``value``."""
        expression = self.expression(expr)
        is_side = not isinstance(expression.tree, int)
        for part in expression.parts:
            is_about_it = part.reads and all(read.path[0] == "value" for read in part.reads)
            yield part, _question_about_value(part, root, is_side) if is_about_it else None

    def _expects(self, expect: ExpectDef | None, cell: _Cell, place: _Place) -> Condition | None:
        """What *expect* asks, if that isn't only about the value of its step."""
        if expect is None or expect.mode != "cel":
            return None
        expr = expect.expr or ""
        if all(read.path[0] == "value" for part in self.expression(expr).parts for read in part.reads):
            self._ask_of(expr, "value", cell)
            return None
        return self.condition(expr, True, place, cell, "expect")

    def _works_out(self, effect: ToolDefinition, cell: _Cell, place: _Place) -> Condition | None:
        """What the tool ``cel`` asks, if it can only give true, false or null."""
        params = effect.params or {}
        expr, strict = params.get("expr"), params.get("strict", False)
        if effect.provider != "cel" or effect.params_json or not isinstance(strict, bool):
            return None
        if not isinstance(expr, str) or "{{" in expr or not self.expression(expr).is_question:
            return None
        return self.condition(expr, strict, place, cell, unset="empty")

    def says(self, expr: str, root: str, cell: _Cell | None, value: int) -> frozenset[bool]:
        """What an expression about ``value`` says of one of the values of *cell*."""
        parts: list[_Results] = []
        for part, question in self._about_value(expr, root):
            if part.always is not None:
                parts.append(frozenset({part.always}))
            elif question is None or cell is None or not cell.is_followed or value < 0:
                parts.append(_ANYTHING)
            else:
                parts.append(frozenset({cell.answer(question, cell.values[value])}))
        return frozenset(each is True for each in self.expression(expr).results(parts))

    def _ask_of(self, expr: str, root: str, cell: _Cell) -> None:
        for part, question in self._about_value(expr, root):
            if question is not None:
                cell.questions.setdefault(question, part.asks)

    def answers(
        self, cell: _Cell, values: Sequence[Any] | None, expect: ExpectDef | None, said: str,
        guess: tuple[Source, ...] = (), can_be: Callable[[Any], bool] | None = None,
        needs: Sequence[str] = (),
    ) -> tuple[Answer, ...]:  # fmt: skip
        """The kinds of results that a step can have, whose values are *values*, or
        any if that is None. *needs*: for each of them, what has to come of what the step
        works out."""
        candidates = cell.candidates(can_be) if values is None else list(values)
        found: dict[int, Answer] = {}
        asked = expect.expr or "" if expect is not None and expect.mode == "cel" else ""
        weight = sum(question is not None for _, question in self._about_value(asked, "value")) if asked else 0
        for value in candidates:
            number = cell.kind_of(value)
            if number in found:
                continue
            passes = frozenset({True}) if expect is None else _EITHER
            own, questions = guess, weight
            if cell.is_odd(value):
                own = (*guess, None)
            if asked:
                passes = self.says(asked, "value", cell, number)
                if len(passes) > 1:  # Nobody follows the value. It is one of the questions.
                    own, questions = (*own, cell.number), weight - 1
            words = None
            if values is not None and said:
                words = f"{said}: {value if isinstance(value, str) else json.dumps(value, default=str)}"
            elif cell.questions:
                words = f"gives {_in_words(value, cell)}"
            is_assumed = isinstance(value, _Assumed)
            by = None
            if needs:
                both = zip(candidates, needs, strict=True)
                by = frozenset(it for one, it in both if cell.kind_of(one) == number)
            found[number] = Answer(number, words, passes, own, is_assumed, questions, by)
        return tuple(found.values())

    def _with_schema(self, cell: _Cell, schema: Any) -> tuple[Answer, ...]:
        """The answers of a prompt whose *schema* leaves out some values."""
        return self._that_fit(cell, schema, _maker(schema))

    def _that_fit(
        self, cell: _Cell, schema: Any, made: Callable[[Any], Any], expect: ExpectDef | None = None,
        guess: tuple[Source, ...] = (), can_be: Callable[[Any], bool] | None = None,
    ) -> tuple[Answer, ...]:  # fmt: skip
        """The answers of a step that doesn't let each value through. *made*: one that it does,
        for a value of the kind that it is to be; ``_ABSENT`` if there is none. *can_be*: what
        else there can be, for a *schema* that is only what is sure."""
        found = cell.kinds((), schema) if cell.is_followed else None
        found = None if found is None else cell.with_assumed(found)
        if found is None:
            return self.answers(cell, None, expect, "", (None,))
        is_any = can_be is not None and _is_free(schema)
        whole = [one if isinstance(one, _Assumed) else made(one) for one in found]
        sure = [one for one in whole if one is not _ABSENT and (is_any or not isinstance(one, _Assumed))]
        return self._first_sure(cell, sure, guess, found if can_be is None else cell.candidates(can_be), expect)

    def _first_sure(
        self, cell: _Cell, sure: list[Any], guess: tuple[Source, ...], others: list[Any],
        expect: ExpectDef | None,
    ) -> tuple[Answer, ...]:  # fmt: skip
        """The answers of each kind that is in *sure*, and of the *others*: nobody has looked
        whether there is one."""
        found = self.answers(cell, sure, expect, "", guess)
        known = {answer.value for answer in found}
        unsure = self.answers(cell, others, expect, "", (None,))
        return (*found, *(answer for answer in unsure if answer.value not in known))

    # -- steps

    def group(self, effects: Any, place: _Place) -> tuple[Effect, ...]:
        return tuple(self.effect(effect, place) for effect in effects)

    def effect(self, effect: Any, place: _Place) -> Effect:
        found = self._effect(effect, place)
        if not isinstance(found, (StepOutline, UseOutline, Off, Open)) or found.cell is None:
            return found
        meta = self._meta_of(effect, self.cells.get((*place.cells, effect.name, _META)))
        return found if meta is None else replace(found, meta=meta)

    def _meta_of(self, effect: Any, cell: _Cell | None) -> Meta | None:
        """What is noted of how *effect* went, if a condition reads that: whether it has
        failed, and how its program ended. Nobody knows the rest before a run."""
        if cell is None or not cell.questions:
            return None
        if not getattr(effect, "enabled", True):
            return Meta(cell.number, self.answers(cell, [{"disabled": True}], None, ""), ())
        asked = {read[0] if read else "" for one in cell.questions for read in one.reads}
        params = getattr(effect, "params", None) or {}
        is_program = isinstance(effect, ToolDefinition) and effect.provider == "shell" and not effect.params_json
        about_error = [asks for one, asks in cell.questions.items() if ("error",) in one.reads]
        is_known = asked <= ({"error", "exit_code"} if is_program else {"error"}) and all(
            asks.is_all and not asks.sizes and not asks.numbers and set(asks.literals) <= {None}
            for asks in about_error  # Whether there is one. Nobody knows what it says.
        )
        #: A program that ends with an error has failed, if that isn't allowed.
        is_strict = is_program and not params.get("allow_nonzero")
        #: Something else can be wrong with the output of one that has ended well.
        is_looked_at = "parse" in params or getattr(effect, "expect", None) is not None

        def answers(error: Any, code: Any, can_be: Callable[[Any], bool]) -> tuple[Answer, ...]:
            fields = {name: one for name, one in (("error", error), ("exit_code", code)) if name in asked}
            schema = {"type": "object", "properties": fields, "required": list(fields)} if is_known else None
            found = self._in_range(cell, schema, (), can_be)
            sure = [answer for answer in found if None not in answer.guess]
            # If there is only one that is sure, it needs no words.
            words = {answer.value: _noted(cell.values[answer.value]) if len(sure) > 1 else None for answer in found}
            return tuple(replace(answer, said=words[answer.value]) for answer in found)

        def went_well(value: Any) -> bool:
            return isinstance(value, dict) and value.get("error") is None and not (
                is_strict and value.get("exit_code")
            )  # fmt: skip

        def has_failed(value: Any) -> bool:
            return isinstance(value, dict) and isinstance(
                value.get("error", None if "error" in asked else ""), str
            ) and (is_looked_at or not is_program or value.get("exit_code") != 0)  # fmt: skip

        cell.limits[id(effect)] = (lambda value: value is None or isinstance(value, dict)), is_known
        ends = {"type": "integer", "minimum": 0, "maximum": 255}
        fails = {"type": ["integer", "null"], "minimum": 0 if is_looked_at else 1, "maximum": 255}
        return Meta(
            cell.number,
            answers({"const": None}, {"const": 0} if is_strict else ends, went_well),
            answers({"type": "string", "minLength": 1}, fails, has_failed),
        )

    def _effect(self, effect: Any, place: _Place) -> Effect:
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
            is_off = not getattr(effect, "enabled", True)
            can_be_missing = is_off or getattr(effect, "on_error", "fail") != "fail"
            cell.has_limits |= can_be_missing or getattr(effect, "expect", None) is not None
            for rule in self.rules:
                if rule.when is not None and rule.roles_of(StepOutline(path, shown))[1]:
                    self._ask_of(rule.when, "when", cell)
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
            cell.limits[id(effect)] = _is_text, True
            if "{{" not in effect.template:
                self._can_be(cell, {"enum": [effect.template]})
                answers = self.answers(cell, [effect.template], None, "")
                return StepOutline(path, shown, answers, number, 1, False, absorbs, False)
            # A name in it can be that of one of its own inputs.
            guess, schema = ((None,), None) if effect.inputs else self._passed_on(effect.template, place)
            self._is_made_of(cell, guess)
            self._can_be(cell, schema)
            answers = self._in_range(cell, schema, guess, _KINDS["string"])
            return StepOutline(path, shown, answers, number, 1, True, absorbs, False)
        if isinstance(effect, PromptDefinition):
            if retries is None and self.prompt_attempts is None:
                return StepOutline(path, shown, (), number)
            if self.prompts_can_plan:
                why = "a model can take it apart into steps of its own during the run"
                if retries is None:
                    attempts = max(1, self.prompt_attempts or 1)
                return Open(path, shown, why, number, absorbs, attempts)
            is_bool = effect.prompt_type == "boolean"
            can_be = _OF_PROMPT.get(effect.prompt_type, _anything)
            cell.limits[id(effect)] = can_be, effect.prompt_type in ("boolean", "text")
            # An empty answer is no number, and so a failure. As a text, it is null.
            can_be = _KINDS.get(effect.prompt_type, can_be)
            if retries is None and self.prompt_attempts is not None:
                attempts = max(1, self.prompt_attempts)
                if self.prompt_attempts < 1:  # No model is asked, and the step gives null.
                    self._can_be(cell, {"enum": [None]})
                    answers = self.answers(cell, [None], None, "")
                    return StepOutline(path, shown, answers, number, 1, True, absorbs, False)
            by_type = {"boolean": {"enum": [True, False]}, "number": {"type": "number"}, "text": {"type": "string"}}
            self._can_be(cell, by_type.get(effect.prompt_type, effect.schema or {}))
            if effect.schema and can_be is _anything:
                answers = self._with_schema(cell, effect.schema)
            else:
                values = [True, False] if is_bool else None
                said = "the model says" if is_bool else ""
                answers = self.answers(cell, values, None, said, can_be=can_be)
            return StepOutline(path, shown, answers, number, attempts, True, absorbs)
        assert isinstance(effect, ToolDefinition)
        if not place.document:
            # A profile can name a tool here that the run may not use. (Of a document that
            # this one uses, all tools are looked at when it is loaded.)
            try:
                require_allowed(effect, self.runtime or {})
            except ValueError:
                return StepOutline(path, shown, (), number)
        expects = self._expects(effect.expect, cell, inner)
        works_out = self._works_out(effect, cell, inner)
        options = [True, False, None] if works_out is not None else _options(effect)
        form = _form(effect) if options is None and effect.provider == "ask" else None
        of_type = _type_of(effect, form)
        cell.limits[id(effect)] = (
            (lambda value: value is None or _matches_type(value, of_type), of_type in ("string", "boolean"))
            if options is None and of_type is not None
            else (_anything, False) if options is None
            else (lambda value: value is None or value in options, True)
        )  # fmt: skip
        said = "somebody answers" if options is not None and works_out is None else ""
        guess, schema = (), {} if of_type is None else {"type": of_type}
        cell.is_from_cel |= effect.provider == "cel"
        if effect.provider in _WORK_IT_OUT:
            guess, schema = self._worked_out(effect, inner)
            self._is_made_of(cell, guess)
        elif effect.provider == "ask":
            schema = {"enum": options} if options is not None else None if form is None else _schema_of(form)
        self._can_be(cell, schema)
        needs = ("yes", "no", "empty") if works_out is not None else ()
        by_value = None if expects is not None else effect.expect
        if works_out is None and effect.provider in _WORK_IT_OUT:
            answers = self._in_range(cell, schema, guess, _anything, by_value)
        elif effect.provider == "ask" and options is None and not (form and _is_any_text(form)):
            made = _never if form is None else partial(_answer_to, form)
            answers = self._that_fit(cell, schema, made, by_value)
        else:
            can_be = _is_written if effect.provider == "ask" else _KINDS.get(of_type, _anything)
            answers = self.answers(cell, options, by_value, said, (), can_be, needs)
        if effect.provider == "ask":
            attempts = 1
        is_strict = works_out is not None and bool((effect.params or {}).get("strict"))
        has_others = bool(guess) or works_out is not None
        is_gate = is_strict or expects is not None or (has_others and by_value is not None)
        return StepOutline(
            path, shown, answers, number, attempts, True, absorbs,
            effect.provider not in _WORK_IT_OUT, works_out, expects, is_gate and not absorbs, None,
            self._works_with(effect, inner) if works_out is None and effect.provider in _WORK_IT_OUT else (),
        )  # fmt: skip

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
        return Condition(True, (), lambda *_: frozenset({"yes", "no", "fails"}))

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
        each, items_of, source = effect.each_def, place.items, None
        made_of: tuple[Source, ...] = ()
        item = (*place.cells, shown, str(len(place.items)), _ITEM)
        if each is not None:
            in_path = ("state", *each.in_path.split("."))
            source = self._source(in_path, place)
            behind = (*self._origins(in_path, place), *(() if self._range(in_path, place) is not None else (None,)))
            made_of = tuple(dict.fromkeys(it for it in behind if it != source))
            written = self._written(each.in_path, place)
            schema = _of_each(self._range(in_path, place))
            items_of = (_Item(each.as_name, item, source, written, schema), *items_of)
        inner = place.but(
            cells=cells,
            frames=((region_effect_names(effect.body), cells), *place.frames),
            open_loops=(*place.open_loops, cells) if is_named else place.open_loops,
            in_unnamed=not is_named,
            items=items_of,
        )
        body = self.group(effect.body, inner)
        condition, items, too_long, length = None, None, False, None
        most = effect.max_iterations
        if effect.while_def is not None:
            by = effect.while_def
            condition = self._decides(by.mode, by.expr, by.strict, inner)
        elif each is not None:
            items = None if written is None else len(written)
            if most is not None and not each.truncate:
                too_long = items is None or items > most
            if items is not None and most is not None:
                items = min(items, most)
            if written is None:
                length = self._length(effect, place)
        # The passes of a `while` run one after the other, whatever its `flow` says.
        is_tree = effect.flow == "tree" and each is not None
        at_once = max(1, effect.max_concurrency or _MANY) if is_tree else 0
        direct = {(*cells, name, *more) for name in region_effect_names(effect.body) for more in ((), (_META,))}
        own = {
            path: cell.number for path, cell in self.cells.items()
            if path[: len(cells)] == cells and path[len(cells) : len(cells) + 1]
            and path[len(cells)] in region_effect_names(effect.body)
        }  # fmt: skip
        if length is not None and length.cell in own.values():
            length = None  # Its passes write it anew, and the loop goes on with the old one.
        return Loop(
            path, shown, body, condition, items, too_long, effect.min_iterations, most,
            effect.on_error, at_once, tuple(own.values()), is_named,
            tuple(number for path, number in own.items() if path not in direct),
            place.in_unnamed, source, made_of,
            self.cells[item].number if item in self.cells else None, length,
        )  # fmt: skip

    @staticmethod
    def _written(in_path: str, place: _Place) -> list[Any] | None:
        """The list at *in_path*, if it is in an input whose value is known before the run."""
        root, _, path = in_path.partition(".")
        name, _, fields = path.partition(".")
        is_item = any(each.name == root for each in place.items)
        if root != "input" or is_item or place.fixed is None or name not in place.fixed:
            return None
        return collection_at(fields, place.fixed[name])[0]

    def _length(self, loop: LoopDefinition, place: _Place) -> Length | None:
        """How long the list of *loop* is, as far as its value says it. None if nothing else
        in the document asks about that value."""
        assert loop.each_def is not None
        path = tuple(part for part in loop.each_def.in_path.split(".") if part)
        found = self._find(("state", *path), place)
        if found is None:
            return None
        cell, fields = found
        cell.loops.add(id(loop))
        # It can be the list of another document, or be in one that several loops go through.
        made_of = place.made_of.get(path[1], ()) if path[0] == "input" else ()
        around = [each.source for each in place.items if self.cells.get(each.cell) is cell]
        schema = self._range(("state", *path), place)
        has_limits = cell.has_limits or (schema is not None and not _is_free(schema))
        is_made = has_limits or any(each is not None for each in made_of) or any(
            one.number in around and len(one.loops) > 1 for one in self.cells.values()
        )
        asked = {question: asks for question, asks in cell.questions.items() if question.more_than is None}
        if len(cell.loops) < 2 and not asked and not is_made:
            return None
        # Each number that makes a difference: for a rule, for the loop, for a condition.
        counts = [rule.at_most for rule in self.rules if rule.at_most is not None]
        ends = {0, *counts, *(n for count in counts for n in range(min(count, 4)))}
        if loop.max_iterations is not None:
            ends.add(loop.max_iterations)
        for question, asks in asked.items():
            if question.reads == (fields,):
                lengths = [*asks.sizes, *(len(it) for it in asks.literals if isinstance(it, list))]
                ends |= {max(0, it - near) for it in lengths for near in (0, 1)}
        for end in ends:
            if end < _LONGEST:
                cell.questions.setdefault(_Question("state", "", (fields,), more_than=end), _Asks(sizes=(end,)))
        lengths_asked = {
            question.more_than: question for question in cell.questions
            if question.more_than is not None and question.reads == (fields,)
        }  # fmt: skip

        def of(value: int, is_exact: bool) -> tuple[int, int | None]:
            if is_exact:
                there = cell.values[value]
                there = there.like if isinstance(there, _Assumed) else there
                number = len(collection_at(".".join(fields), there)[0])
                return number, number
            more = {n: cell.answer(it, cell.values[value]) for n, it in lengths_asked.items()}
            low = max((n + 1 for n, is_so in more.items() if is_so), default=0)
            return low, min((n for n, is_so in more.items() if not is_so), default=None)

        given = self._given(cell, place)
        return Length(
            cell.number, of, max(lengths_asked) + 1, () if given is None else (given,), is_made,
        )  # fmt: skip

    def use(
        self, effect: UseDefinition, path: str, shown: str, place: _Place,
        cell: _Cell, attempts: int, absorbs: bool,
    ) -> Effect:  # fmt: skip
        found = self._child(effect, place)
        if isinstance(found, str):
            return Open(path, shown, found, cell.number, absorbs, attempts)
        (child, declared, child_outputs), folder, came_in, around = found
        expects = self._expects(effect.expect, cell, place)
        cells = (*place.cells, _CHILD)
        names = region_effect_names(child.effects) | region_effect_names(child.finally_effects)
        given = {name: self._passed_on(value, place) for name, value in (effect.inputs or {}).items()}
        inner = _Place(
            place.names, cells, ((names, cells),), (), False, folder, came_in, around,
            (), declared, _fixed_inputs(declared, effect.inputs or {}),
            {name: guess for name, (guess, _) in given.items()},
            {
                name: _as_type(schema, (declared.get(name) or {}).get("type"))
                for name, (_, schema) in given.items()
            },
            cells,
        )  # fmt: skip
        group = self.dynamic(child, "", shown, inner)
        own = [(p, c.number) for p, c in self.cells.items() if p[: len(cells)] == cells]
        outputs = normalize_outputs(effect.outputs, context="") or child_outputs
        cell.limits[id(effect)] = (lambda value: value is None or (bool(outputs) and isinstance(value, dict))), not outputs
        asked = {read[0] for one in cell.questions for read in one.reads if read}
        made_of, fields = {}, {}
        for name, at in outputs.items():
            made_of[name] = self._origins(("state", *at.split(".")), inner)
            self._is_made_of(cell, made_of[name], name)
            schema = self._range(("state", *at.split(".")), inner)
            fields[name] = {"not": {}} if schema is None else schema
        self._can_be(cell, {"type": "object", "properties": fields, "required": list(fields)} if fields else {"enum": [None]})
        guess = tuple(it for name, each in made_of.items() if name in asked for it in each)
        by_value = None if expects is not None else effect.expect
        sure = values = [None]
        if outputs:
            known = {name: one for name, one in fields.items() if name in asked}
            whole = {"type": "object", "properties": known, "required": list(known)}
            rest = {name: one for name, one in fields.items() if name not in asked}
            sure = _with_outputs(self._sure(cell, whole, []), known, {
                name for name, one in rest.items() if _is_free(one) and _is_of(one, _TOO_LARGE)
            }, rest)  # fmt: skip
            values = _with_outputs(cell.candidates(_is_map), known, set(rest), rest)
        answers = self._first_sure(cell, sure, guess, values, by_value)
        is_gate = expects is not None or (bool(guess) and by_value is not None)
        return UseOutline(
            path, shown, group, answers, cell.number, attempts, absorbs,
            tuple(number for p, number in own if p[len(cells)] != _INPUT),
            tuple(number for p, number in own if p[len(cells)] == _INPUT),
            expects, is_gate and not absorbs,
        )  # fmt: skip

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
            key = found.path
            doc = None if key in self._children else load_orch(found.named, file_cache=self.file_cache)
            where = (found.path.parent, found.came_in, (*place.around, found.path))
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
                self._children[key] = made, *_interface(doc or {})
            except Exception:
                # It can't run either. That is for another check to say.
                self._children[key] = "its document can't be read before the run"
        child = self._children[key]
        return child if isinstance(child, str) else (child, *where)


def _with_outputs(
    found: list[Any], asked: Iterable[str], can_be_large: set[str], rest: Iterable[str]
) -> list[Any]:
    """Each map in *found* as a ``use`` has it, with all of its outputs: those that somebody
    has *asked* for, and the *rest*, where there can be a number that no condition can read."""
    made_whole: list[Any] = []
    for value in found:
        like = value.like if isinstance(value, _Assumed) else value or {}
        large = can_be_large if _TOO_LARGE in like.values() else ()
        made = {name: like.get(name) for name in asked}
        made |= {name: _TOO_LARGE if name in large else 0 for name in rest}
        made_whole.append(_Assumed(made, value.says) if isinstance(value, _Assumed) else made)
    return made_whole


def _question_about_value(part: _Part, root: str, is_side: bool) -> _Question:
    """What *part* asks, which only reads ``value``."""
    text = part.text
    for read in reversed(part.reads):
        text = _replaced(text, part, read, read.path[1:])
    return _Question(root, text, tuple(read.path[1:] for read in part.reads), is_side)


def _replaced(text: str, part: _Part, read: _Read, fields: tuple[str, ...]) -> str:
    """The *text* of *part*, where *read* reads *fields* of the value that it is about."""
    before, after = text[: read.start - part.start], text[read.end - part.start :]
    return before + ".".join((_HERE, *fields)) + after


#: Tools that give the same each time for the same, and fail each time or never. Whether one
#: can, is a question to what it works with.
_WORK_IT_OUT = (
    "base64", "cel", "csv", "hash", "hex", "html_extract", "json", "math", "regex", "validate_yaml", "xml",
)  # fmt: skip
#: A template that only puts in one thing.
_ONE_TAG = re.compile(r"\{\{\{?&?\s*([\w.]+)\s*\}?\}\}")


#: A schema that is deeper, or has more in it, isn't followed: one that a loop puts into
#: itself has no end.
_DEEPEST, _MOST_PARTS = 12, 5000
#: The keys of a schema that only say of which type a value is, and those of one whose fields
#: each stand for themselves.
_ONLY_TYPE = frozenset({"type", "title", "description", "default", "examples", "$schema"})
_ONLY_FIELDS = _ONLY_TYPE | {"properties", "required", "additionalProperties"}


def _is_free(schema: Any) -> bool:
    """Whether *schema* allows each value there is, or each one of a type."""
    return isinstance(schema, Mapping) and _ONLY_TYPE.issuperset(schema)


def _has_no_end(schema: Any) -> bool:
    level, parts = [schema], 1
    for _ in range(_DEEPEST):
        inner = (one.values() if isinstance(one, Mapping) else one for one in level if isinstance(one, (Mapping, list)))
        level = [part for parts_of_one in inner for part in parts_of_one]
        parts += len(level)
        if not level or parts > _MOST_PARTS:
            return bool(level)
    return True


def _field_of(schema: Any, fields: Sequence[str]) -> Any:
    """Of a value that *schema* allows, what can be in the field that *fields* lead to. None if
    that isn't said there."""
    for name in fields:
        if _is_free(schema) and schema.get("type", "object") == "object":
            schema = {}
        elif isinstance(schema, Mapping) and _ONLY_FIELDS.issuperset(schema):
            schema = (schema.get("properties") or {}).get(name)
        else:
            return None
        schema = _as_keys(schema)
    return schema


def _of_each(schema: Any) -> Any:
    """The same for what is in a list."""
    if _is_free(schema):
        return {} if schema.get("type", "array") == "array" else None
    known = _ONLY_TYPE | {"items", "minItems", "maxItems"}
    is_known = isinstance(schema, Mapping) and known.issuperset(schema)
    return _as_keys(schema.get("items", {})) if is_known else None


def _as_keys(schema: Any) -> Any:
    """A schema can be ``true``, too, which allows everything. None for one that says nothing
    of what there can be."""
    return {} if schema is True else schema if isinstance(schema, Mapping) else None


def _as_type(schema: Any, kind: Any) -> Any:
    """What comes of the values that *schema* allows, where only one of the type *kind* can be:
    as a text, or read from one. None if nobody knows."""
    if schema is None or kind is None:
        return schema
    there = schema.get("type")
    if _is_free(schema) and there in (None, "string", kind):
        return {"type": kind}
    values = schema.get("enum")
    is_it = isinstance(values, list) and values and all(_matches_type(each, str(kind)) for each in values)
    return schema if there == kind or is_it else None


def _maker(schema: Any) -> Callable[[Any], Any]:
    """Makes of a value one that *schema* allows, or ``_ABSENT``."""
    from .schema_corners import extended_validator

    fits = None if _is_free(schema) else extended_validator(schema).is_valid

    def made(value: Any) -> Any:
        whole = _filled(value, schema)
        try:
            return whole if (_is_of(schema, whole) if fits is None else fits(whole)) else _ABSENT
        except Exception:  # The schema is none, or a part of one.
            return _ABSENT

    return made


def _is_text(value: Any) -> bool:
    return value is None or isinstance(value, str)


def _noted(value: Any) -> str | None:
    """What is noted of a step, in words: how its program has ended."""
    code = None if isinstance(value, _Assumed) or not isinstance(value, dict) else value.get("exit_code")
    return None if code is None else f"meta.exit_code {json.dumps(code)}"


def _is_written(value: Any) -> bool:
    """Whether it is an answer that a question takes: a text with something in it."""
    return isinstance(value, str) and bool(value.strip())


def _is_map(value: Any) -> bool:
    return isinstance(value, dict)


def _anything(_value: Any) -> bool:
    return True


def _is_of(schema: Mapping[str, Any], value: Any) -> bool:
    """Whether *value* has a type that *schema* allows, and is within its limits. Of every
    type there is a value for each answer, also between the limits, so nothing else is
    missing then."""
    size: Any = len(value) if isinstance(value, list) else value
    names = ("minItems", "maxItems") if isinstance(value, list) else ("minimum", "maximum")
    least, most = (limit if _is_number(limit := schema.get(name)) else None for name in names)
    is_size = isinstance(size, (int, float)) and not isinstance(size, bool)
    if is_size and ((least is not None and size < least) or (most is not None and size > most)):
        return False
    types = schema.get("type")
    if types is None:
        return True
    return any(
        value is None if kind == "null"
        else (isinstance(value, float) and value.is_integer()) or _matches_type(value, kind)
        if kind == "integer" else _matches_type(value, kind)
        for kind in (types if isinstance(types, list) else [types])
    )  # fmt: skip


def _filled(value: Any, schema: Any) -> Any:
    """*value* with what *schema* says that it has to have."""
    if not isinstance(schema, Mapping):
        return value
    items = schema.get("items")
    if isinstance(value, list) and isinstance(items, Mapping):
        return [_filled(one if _is_of(items, one) else _plain(items), items) for one in value]
    if not isinstance(value, dict):
        return value
    fields = schema.get("properties") or {}
    made = {name: _filled(one, fields.get(name)) for name, one in value.items()}
    for name in schema.get("required") or ():
        if name not in made:
            field = fields.get(name) or {}
            made[name] = _filled(_plain(field), field)
    return made


def _plain(schema: Any) -> Any:
    """Something that *schema* allows, most likely."""
    schema = _as_keys(schema) or {}
    enum = schema.get("enum")
    return enum[0] if enum else _PLAIN.get(str(schema.get("type")), "a text")


_PLAIN = {"number": 0.5, "integer": 1, "boolean": True, "array": [], "object": {}}

#: What a step gives that has gone well, by the type of it: never null.
_KINDS: dict[str | None, Callable[[Any], bool]] = {
    kind: partial(_matches_type, declared_type=kind) for kind in ("string", "number")
}
#: What a prompt can give, by its ``prompt_type``, if that isn't any JSON value.
_OF_PROMPT: dict[str, Callable[[Any], bool]] = {
    "text": _is_text,
    "boolean": lambda value: value is None or isinstance(value, bool),
    "number": lambda value: value is None or _matches_type(value, "number"),
}


def _in_words(value: Any, cell: _Cell) -> str:
    """A value as it is shown in a way that breaks a rule."""
    if isinstance(value, _Assumed):
        names = {question.text: question for question in cell.questions}
        so = [
            names[text].text.replace(_HERE, "value")
            for (text, root), said in value.says.items() if root == "when" and said is True
        ]  # fmt: skip
        return f"something with {' and '.join(so)}" if so else "something else"
    if _is_too_large(value):
        what = "a number that is too large for a condition"
        return f"something with {what}" if isinstance(value, (dict, list)) else what
    if isinstance(value, list) and value and value == [value[0]] * len(value) and value[0] in _FILLED_WITH:
        # What is in it can be anything else, and it may stand for all that are longer.
        more = " or more" if cell.answers([*value, value[0]]) == cell.answers(value) else ""
        return f"a list with {'one thing' if len(value) == 1 else f'{len(value)} things'}{more} in it"
    text = json.dumps(value, default=str, ensure_ascii=False)
    return text if len(text) <= 60 else f"{text[:57]}..."


def _fixed_inputs(declared: Mapping[str, Any], inputs: Mapping[str, Any]) -> dict[str, Any]:
    """The *inputs* of a ``use`` whose values are written there, and the defaults of those
    that aren't, as its document gets them."""
    from .use import reference_path

    fixed = {
        name: value
        for name, value in inputs.items()
        if reference_path(value) is None and not (isinstance(value, str) and "{{" in value)
    }
    others = {
        name: one for name, one in declared.items()
        if name in fixed or (name not in inputs and isinstance(one, Mapping) and "default" in one)
    }  # fmt: skip
    try:
        return check_interface_inputs({"inputs": others}, fixed, label="")
    except ValueError:
        return {}


def _type_of(effect: ToolDefinition, form: Mapping[str, Any] | None) -> str | None:
    """The type that the value of a tool has, if it is always the same. *form*: of ``ask``."""
    if form is not None:
        return str(form["fields"][0]["type"]) if form["single"] else "object"
    is_text = effect.provider == "shell" and not effect.params_json and "parse" not in (effect.params or {})
    return "string" if is_text else None


#: The keys of a question, a field or an option that only change what a person reads.
_ONLY_SHOWN = ("title", "details", "question", "label", "description", "preview", "page")


def _form(effect: ToolDefinition) -> Mapping[str, Any] | None:
    """What ``ask`` asks for. None if that is only known during the run."""
    from ..ask.form import read_form

    def is_open(value: Any) -> bool:
        return isinstance(value, str) and "{{" in value

    def fixed(one: Any) -> Any:
        """*one* with some text for what is only shown, and without what counts if nobody
        answers: that is an answer as well."""
        if not isinstance(one, Mapping):
            return one
        found = {name: value for name, value in one.items() if name not in ("default", "countdown")}
        for name in _ONLY_SHOWN:
            if is_open(found.get(name)):
                found[name] = "a text"
        if isinstance(found.get("options"), list):
            found["options"] = [fixed(each) for each in found["options"]]
        return found

    if effect.params_json:
        return None
    params = fixed(effect.params or {})
    if isinstance(params.get("fields"), Mapping):
        params["fields"] = {name: fixed(one) for name, one in params["fields"].items()}
    form = read_form(params, step="a step", is_open=is_open).form
    return None if form is None else form.data


def _is_any_text(form: Mapping[str, Any]) -> bool:
    """Whether the answer to *form* can be any text there is."""
    entry = form["fields"][0]
    is_free = entry["type"] == "string" and "format" not in entry and entry["required"]
    return bool(form["single"]) and is_free and (entry.get("options") is None or bool(entry.get("other")))


def _schema_of(form: Mapping[str, Any]) -> dict[str, Any]:
    """What an answer to *form* can be. ``_answer_to`` knows it for sure."""

    def of(entry: Mapping[str, Any]) -> dict[str, Any]:
        options = None if entry.get("other") else entry.get("options")
        values = None if options is None else [each["value"] for each in options]
        least, most = entry.get("min"), entry.get("max")
        found: dict[str, Any] = {"type": entry["type"]}
        if entry["type"] == "array":
            if entry["required"]:  # Otherwise it can be empty all the same.
                found["minItems"] = max(1, least or 0)
            if values is not None:
                found |= {"items": {"enum": values}, "maxItems": min(len(values), most or len(values))}
            elif most is not None:
                found["maxItems"] = most
        elif values is not None:
            found = {"enum": values}
        else:
            found |= {name: limit for name, limit in (("minimum", least), ("maximum", most)) if limit is not None}
        if "when" in entry or not (entry["required"] or entry["type"] == "array"):
            can_be_null = {"enum": [*found["enum"], None]} if "enum" in found else {"type": [entry["type"], "null"]}
            found |= can_be_null
        if "format" in entry or "when" in entry:
            found["not"] = {}  # Not each of these, and nobody has looked which.
        return found

    fields = {entry["name"]: of(entry) for entry in form["fields"]}
    if form["single"]:
        return fields["value"]
    return {"type": "object", "properties": fields, "required": list(fields)}


def _answer_to(form: Mapping[str, Any], value: Any) -> Any:
    """What ``ask`` gives for an answer with what is in *value*, or ``_ABSENT`` if it doesn't
    take that."""
    from ..ask.form import look_at_answer

    fields = form["fields"]
    given = {"value": value} if form["single"] else value
    if not isinstance(given, dict) or not {entry["name"] for entry in fields}.issuperset(given):
        return _ABSENT
    answer = {entry["name"]: given.get(entry["name"], _some_answer(entry)) for entry in fields}
    for entry in fields:
        name, options = entry["name"], entry.get("options")
        if isinstance(answer[name], list) and options is not None and answer[name][:1] == [_FILLED_WITH[0]]:
            answer[name] = [each["value"] for each in options][: len(answer[name])]
    looked = look_at_answer(form, answer["value"] if form["single"] else answer)
    if looked.problems:
        return _ABSENT
    return looked.values["value"] if form["single"] else looked.values


def _some_answer(entry: Mapping[str, Any]) -> Any:
    """Something that the field *entry* takes, most likely."""
    values = [each["value"] for each in entry.get("options") or ()]
    if entry["type"] == "array":
        least = max(1, int(entry.get("min", 1)))
        return (values or ["a text"] * least)[:least]
    if values:
        return values[0]
    if "format" in entry:
        of_format = {"date": "2026-12-30", "time": "14:30", "date-time": "2026-12-30T14:30"}
        return of_format.get(entry["format"], ".")
    if entry["type"] in ("integer", "number"):
        return entry.get("min", entry.get("max", 1))
    return _PLAIN.get(entry["type"], "a text")


def _never(_value: Any) -> Any:
    return _ABSENT


def _interface(document: Mapping[str, Any]) -> tuple[Mapping[str, Any], Mapping[str, str]]:
    """The inputs that a document declares, and the path of each of its outputs."""
    outputs = (document.get("interface") or {}).get("outputs")
    return _declared_inputs(document), normalize_outputs(outputs, context="")


def _declared_inputs(document: Mapping[str, Any]) -> Mapping[str, Any]:
    interface = document.get("interface")
    inputs = interface.get("inputs") if isinstance(interface, Mapping) else None
    return {
        name: one for name, one in (inputs.items() if isinstance(inputs, Mapping) else ())
        if isinstance(one, Mapping)
    }  # fmt: skip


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
                seen[cell, value] = builder.says(when, "when", one, value)
            return seen[cell, value]

        return says

    made += map(rule_of, rules)
    names = region_effect_names(root.effects) | region_effect_names(root.finally_effects)
    place = _Place(
        frames=((names, ()),), folder=folder, came_in=came_in,
        declared=(inputs := _declared_inputs({"interface": interface})),
        ranges={name: {"type": one["type"]} if isinstance(one.get("type"), str) else {} for name, one in inputs.items()},
    )  # fmt: skip
    # First to know which steps there are, then with what each value is compared: a
    # condition can read a step that stands further down. Each value has to be one of its
    # kind for all questions, so this ends with the first time that finds no new one, and
    # nothing new of what a value can be, or is made of.
    times, found, before = 0, 0, -1
    while times < 3 or found != before:
        times, before, ranges = times + 1, found, builder.ranges
        for cell in builder.cells.values():
            cell.start_again()
        builder._ranges = {}
        group = builder.dynamic(root, "", "the document", place)
        builder.ranges = builder._ranges
        if builder.ranges != ranges:
            # Of what a value is made, is said anew: some of it was only unknown before.
            builder.made_of.clear()
            found = -2
            continue
        found = sum(len(cell.questions) for cell in builder.cells.values())
        found += sum(len(each) for of in builder.made_of.values() for each in of.values())
    return group, [
        Rule(
            r.step, r.only_after, r.when, r.at_most, r.always_after, met(r.when),
            len(builder.expression(r.when).parts),
        )
        if r.when is not None
        else r
        for r in made
    ], builder


def rule_of(written: Mapping[str, Any]) -> Rule:
    """An entry of ``rules:``."""
    keys = ("only_after", "when", "at_most", "always_after")
    return Rule(written["step"], **{key: written[key] for key in keys if key in written})


def document_outline(
    root: DynamicDefinition, rules: Sequence[Mapping[str, Any]], **where: Any
) -> tuple[Group, list[Rule]]:
    return _outline(root, rules, **where)[:2]
