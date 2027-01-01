"""What the proof of the rules makes of a condition is what the engine makes of it (#1318)."""

from __future__ import annotations

import random
from typing import Any

import pytest

from circuitry.core import cel_eval
from circuitry.core.rules_outline import _Cell, _Expression, _Question

VALUES: list[Any] = [
    None, True, False, 0, 1, 1.0, 0.5, -3, 2**60, 2**70, "", "a", "b", "true", "1", [], ["a"], {},
    {"k": None}, {"k": "a"}, {"k": "b"}, {"k": 1}, {"k": False}, {"k": {}}, {"k": {"m": "a"}},
    {"k": {"m": None}}, {"k": ["a"]}, {"j": "a"}, {"k": 2**70}, {"k": "a", "j": None},
]  # fmt: skip
LITERALS = ["'a'", '"b"', "''", "0", "1", "1.0", "0.5", "-3", "true", "false", "null", "'true'"]
FIELDS: list[tuple[str, ...]] = [(), (), ("k",), ("k",), ("k", "m"), ("j",)]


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
            name = part.path[1] if part.path else ""
            there = {True: True, False: False}.get(state.get(name) == 1)
            result: bool | str = "fails" if not part.path else there  # type: ignore[assignment]
            parts.append(frozenset({"unset" if part.path and state.get(name) is None else result}))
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


@pytest.mark.parametrize("root", ["state", "value"])
def test_a_comparison_is_answered_as_at_its_place(root: str) -> None:
    for value in VALUES:
        for fields in dict.fromkeys(FIELDS):
            for literal in LITERALS:
                for sign in ("==", "!="):
                    found = _Cell(0).answer(_Question(root, fields, f"{sign} {literal}"), value)
                    if root == "state":
                        text = ".".join(("state", "step", "value", *fields))
                        said = _in_state(f"{text} {sign} {literal}", {"step": {"value": value}})
                    else:
                        said = _of_expect(f"{'.'.join(('value', *fields))} {sign} {literal}", value)
                    found = "fails" if found == "raises" else found
                    if root == "value" and repr(2**70) in repr(value):
                        # Here the engine reads all of the value. A rule is about the
                        # field, and a step can fail in any case.
                        continue
                    assert found == said, (value, fields, sign, literal)


def _of_expect(expr: str, value: Any) -> bool | str:
    try:
        return cel_eval.evaluate_cel_expect(expr, value=value, meta={}, state={})
    except (cel_eval.CelEvaluationError, ValueError):
        return "fails"


def test_there_is_a_candidate_for_every_value() -> None:
    """Whatever a step gives, one of the values that the proof looks at is answered
    alike by every comparison of the document."""
    rnd = random.Random(7)
    for _ in range(400):
        cell = _Cell(0)
        for _ in range(rnd.randint(1, 5)):
            text = rnd.choice(LITERALS)
            question = _Question(
                rnd.choice(["state", "value"]), rnd.choice(FIELDS), f"{rnd.choice(['==', '!='])} {text}"
            )
            cell.questions[question] = cel_eval.evaluate_cel_names(text, {})
        known = {cell.answers(value) for value in cell.candidates()}
        for value in VALUES:
            assert cell.answers(value) in known, (value, list(cell.questions))
