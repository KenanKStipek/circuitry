"""What the proof of the rules makes of a condition is what the engine makes of it (#1318)."""

from __future__ import annotations

import random
from typing import Any

import jsonschema
import pytest

from circuitry.core import cel_eval
from circuitry.core.rules_outline import (
    _ABSENT,
    _as_decimal,
    _Cell,
    _Expression,
    _Question,
    _replaced,
)

VALUES: list[Any] = [
    None, True, False, 0, 1, 1.0, 0.5, -3, 2**60, 2**70, "", "a", "b", "true", "1", [], ["a"], {},
    {"k": None}, {"k": "a"}, {"k": "b"}, {"k": 1}, {"k": False}, {"k": {}}, {"k": {"m": "a"}},
    {"k": {"m": None}}, {"k": ["a"]}, {"j": "a"}, {"k": 2**70}, {"k": "a", "j": None},
]  # fmt: skip
LITERALS = ["'a'", '"b"', "''", "0", "1", "1.0", "0.5", "-3", "true", "false", "null", "'true'"]
FIELDS = ["", "", ".k", ".k", ".k.m", ".j"]
#: Questions about a value, and about a field in it. {} is the path of it.
FORMS = [
    *(f"{{}} {sign} {literal}" for sign in ("==", "!=") for literal in LITERALS),
    *(f"{{}} {sign} {number}" for sign in ("<", "<=", ">", ">=") for number in ("0", "1", "0.5", "7", "-3")),
    "{}", "has({}.k)", "1 < {}", "{} in ['a', 'b', 1]", "{} in [true, null]", "{} == ['a']",
    "{} == {{'k': 'a'}}", "size({}) > 0", "size({}) == 1", "{}.size() <= 3", "size({})",
]
#: Those whose answers nobody can list.
OPEN = [
    "{}.startsWith('a')", "{}.matches('^[a-z]')", "{}.contains('ru')", "{} < 'b'", "{}['k'] == 'a'",
    "{}.all(x, x == 'a')", "'a' in {}", "{} + 1 == 2", "{}.exists(x, x == null)", "{} == 'a' ? {} : 1",
    "string({}) == '1'", "{}.k == {}.j", "has({}.k) ? {}.k == 'a' : true",
]


def _in_state(expr: str, state: dict[str, Any]) -> bool | str:
    """What an ``if`` makes of it, where "unset" counts as false unless it is strict."""
    try:
        said = cel_eval.evaluate_cel(expr, state)
    except cel_eval.CelEvaluationError:
        return "fails"
    try:
        cel_eval.evaluate_cel(expr, state, strict=True)
    except cel_eval.CelEvaluationError:
        return "unset"
    return said


def _expression(rnd: random.Random, parts: int, depth: int = 0) -> str:
    kind = rnd.random()
    if depth > 4 or kind < 0.25:
        return rnd.choice([f"state.p{rnd.randrange(parts)} == 1", "1/0 == 1", "state.none == 1"])
    if kind < 0.45:
        return f"!({_expression(rnd, parts, depth + 1)})"
    sign = rnd.choice(["&&", "||"])
    return f"({_expression(rnd, parts, depth + 1)} {sign} {_expression(rnd, parts, depth + 1)})"


def test_a_whole_comes_from_its_parts_as_in_the_engine() -> None:
    rnd = random.Random(1318)
    words: dict[bool | str, int] = {}
    for _ in range(3000):
        expr = _expression(rnd, 4)
        state = {f"p{n}": rnd.choice([0, 1, 1, None]) for n in range(4)}
        expression = _Expression(expr)
        parts = []
        for part in expression.parts:
            name = part.reads[0].path[1] if part.reads else ""
            there = {True: True, False: False}.get(state.get(name) == 1)
            result: bool | str = "fails" if not part.reads else there  # type: ignore[assignment]
            parts.append(frozenset({"unset" if part.reads and state.get(name) is None else result}))
        (found,) = expression.results(parts)
        assert found == _in_state(expr, state), (expr, state)
        words[found] = words.get(found, 0) + 1
    assert min(words[word] for word in (True, False, "unset", "fails")) > 100


def test_a_value_that_can_t_be_read_fails_the_whole() -> None:
    expression = _Expression("true || state.a == 1 || state.b == 1")
    sure = frozenset({True})
    assert expression.results([sure, frozenset({"raises"}), sure]) == {"fails"}
    assert expression.results([sure, frozenset({False, "raises"}), sure]) == {True, "fails"}
    with pytest.raises(cel_eval.CelEvaluationError):
        cel_eval.evaluate_cel("true || state.a == 1", {"a": 2**70})


ROOTS = {"state": "state.step.value", "value": "value", "when": "value"}


def _ask(cell: _Cell, root: str, expr: str) -> list[_Question]:
    """Gives *cell* the questions of *expr*, as the outline does."""
    expression = _Expression(expr)
    asked = []
    for part in expression.parts:
        text, reads = part.text, []
        for read in reversed(part.reads):
            fields = read.path[3:] if root == "state" else read.path[1:]
            reads.append(fields)
            text = _replaced(text, part, read, fields)
        side = not isinstance(expression.tree, int)
        asked.append(_Question(root, text, tuple(reads[::-1]), side))
        cell.questions.setdefault(asked[-1], part.asks)
    return asked


def _said(root: str, expr: str, value: Any) -> bool | str:
    """What the engine makes of it."""
    if root == "state":
        return _in_state(expr, {} if value is _ABSENT else {"step": {"value": value}})
    try:
        if root == "value":
            return cel_eval.evaluate_cel_expect(expr, value=value, meta={}, state={})
        return bool(cel_eval.evaluate_cel_names(expr, {"value": _as_decimal(value)}))
    except (cel_eval.CelEvaluationError, ValueError):
        return "fails"


@pytest.mark.parametrize("root", list(ROOTS))
def test_a_question_is_answered_as_at_its_place(root: str) -> None:
    for form in (*FORMS, *OPEN):
        for field in dict.fromkeys(FIELDS):
            path = ROOTS[root] + field
            expr = form.format(*[path] * 4)
            cell = _Cell(0)
            (question,) = _ask(cell, root, expr)
            for value in (*VALUES, _ABSENT) if root == "state" else VALUES:
                found = cell.answer(question, value)
                assert ("fails" if found == "raises" else found) == _said(root, expr, value), (
                    expr, value,
                )  # fmt: skip


def test_true_and_false_don_t_hide_where_something_is() -> None:
    for expr in (
        "value == true", "true == value", "value.k == 'true' && !(value == false)", "!value || false",
        "value == r'\\' || value == true", "value == 'it\\'s true' || value == false", "(true) != value.k",
    ):  # fmt: skip
        cell = _Cell(0)
        for question, value in ((q, v) for q in _ask(cell, "value", expr) for v in VALUES):
            cell.answer(question, value)
        expression = _Expression(expr)
        for value in VALUES:
            parts = [
                frozenset({cell.answer(q, value) if part.always is None else part.always})
                for part, q in zip(expression.parts, _ask(cell, "value", expr), strict=True)
            ]
            assert expression.results(parts) == {_said("value", expr, value)}, (expr, value)


@pytest.mark.parametrize("seed", range(6))
def test_there_is_a_candidate_for_every_value(seed: int) -> None:
    """Whatever a step gives, one of the values that the proof looks at is answered
    alike by every question of the document."""
    rnd = random.Random(seed)
    numbers = [rnd.choice([n, n + 0.5]) for n in range(-5, 10)]
    for nth in range(60):
        cell = _Cell(0)
        for _ in range(rnd.randint(1, 4)):
            root, form = rnd.choice(list(ROOTS)), rnd.choice(FORMS)
            _ask(cell, root, form.format(ROOTS[root] + rnd.choice(FIELDS)))
        if nth % 2:
            form, field = rnd.choice(OPEN), rnd.choice(FIELDS)
            for root in rnd.sample(list(ROOTS), 2):
                _ask(cell, root, form.format(*[ROOTS[root] + field] * 4))
        candidates = cell.candidates()
        if not cell.is_followed:
            continue
        known = {cell.answers(value) for value in candidates}
        others = [*numbers, "abc", "truth", [1, 2], ["a", "b", "c"], {"k": "abc"}, {"k": 0.7, "j": 3}]
        for value in (*VALUES, *others, *({"k": number} for number in numbers)):
            answers = cell.answers(value)
            if "raises" in answers and isinstance(value, dict):
                # An `expect` reads the whole value, and fails for a number in it that is too
                # large. A step can fail in any case.
                continue
            assert answers in known, (value, list(cell.questions))


def test_so_it_is_for_every_value_that_a_schema_allows() -> None:
    of_field: list[dict[str, Any]] = [
        {"type": "boolean"}, {"type": "string"}, {"type": "integer"}, {"type": "number"}, {},
        {"type": ["string", "null"]}, {"type": "object"}, {"type": "array"}, {"enum": ["a", "b"]},
    ]  # fmt: skip
    fields = [None, True, False, 0, 1, 1.0, 2, 0.5, -3, "", "a", "b", "true", [], ["a"], {}, {"m": "a"}]
    values = [{}, *({"k": one} for one in fields), *({"k": one, "j": 1} for one in fields)]
    rnd = random.Random(3)
    left_out = 0
    for _ in range(300):
        schema = {"type": "object", "properties": {"k": rnd.choice(of_field)}}
        if rnd.random() < 0.5:
            schema["required"] = ["k"]
        cell = _Cell(0)
        for _ in range(rnd.randint(1, 3)):
            root = rnd.choice(list(ROOTS))
            _ask(cell, root, rnd.choice(FORMS).format(ROOTS[root] + rnd.choice(["", ".k", ".k", ".k.m"])))
        known = {cell.answers(value) for value in cell.kinds((), schema) or ()}
        for value in values:
            if jsonschema.Draft202012Validator(schema).is_valid(value):
                assert cell.answers(value) in known, (schema, value, list(cell.questions))
        left_out += known < {cell.answers(value) for value in cell.candidates()}
    assert left_out > 100
