"""A whole number that is too large for CEL's 64 bits is a double in an
expression, and exact everywhere else (#1336).

What both engines give is in electricity's corpus and in the conformance cases
``c1336-*``.
"""

from __future__ import annotations

from typing import Any

import pytest

from circuitry.core.cel_eval import (
    CelEvaluationError,
    CelValidationError,
    decision_inputs,
    evaluate_cel,
    evaluate_cel_expect,
    evaluate_cel_names,
    evaluate_cel_value,
    validate_cel_syntax,
)

LARGE = [2**63, -(2**63) - 1, 2**64, 10**30, 10**400, -(10**400)]


def _refused(number: str, limit: str = "up to 9223372036854775807") -> str:
    return (
        f"the result has {number}, and CEL can only pass on whole numbers {limit} exactly. "
        "Take it from the step itself, with a tag or with from:"
    )


@pytest.mark.parametrize("number", LARGE, ids=range(len(LARGE)))
def test_a_condition_counts_it_as_a_double_and_keeps_its_state(number: int) -> None:
    value = {"id": number, "ids": [number], "by_id": {number: "x", "a": 1}}
    state = {"order": value}
    above = number > 0
    assert evaluate_cel("state.order.id > 1e18", state) is above
    assert evaluate_cel("state.order.ids.exists(id, id == state.order.id)", state)
    assert evaluate_cel("size(state.order.by_id) == 1 && state.order.by_id.a == 1", state)
    for given in (value, 2):
        assert evaluate_cel_expect("has(value.id) || value == 2", value=given, meta={}, state=state)
    assert evaluate_cel_names("id > 1e18", {"id": number}) is above
    assert decision_inputs("state.order.id > 1e18", state) == ({"state.order.id": number}, [])
    assert state == {"order": {"id": number, "ids": [number], "by_id": {number: "x", "a": 1}}}


@pytest.mark.parametrize("expr", ["state.id", "[1, {'a': state.id}]", "state", "true ? state.id : 1.0"])
def test_a_result_has_no_rounded_number(expr: str) -> None:
    with pytest.raises(CelEvaluationError) as error:
        evaluate_cel_value(expr, {"id": 12000000000000000000})
    assert str(error.value) == (
        f"CEL evaluation failed for {expr!r}: {_refused('12000000000000000000')}"
    )


@pytest.mark.parametrize(
    ("number", "says"),
    [
        (-(2**63) - 1, _refused("-9223372036854775809", "down to -9223372036854775808")),
        (10**39, _refused("1" + "0" * 39)),
        (10**40, _refused("1" + "0" * 19 + "... (41 digits)")),
        # Python writes no int of more than 4300 digits.
        (-(10**5000), _refused("-1" + "0" * 19 + "... (5001 digits)", "down to -9223372036854775808")),
    ],
    ids=["lower", "40-digits", "41-digits", "5001-digits"],
)
def test_the_error_names_the_number(number: int, says: str) -> None:
    with pytest.raises(CelEvaluationError) as error:
        evaluate_cel_names("id", {"id": number})
    assert str(error.value) == f"CEL evaluation failed for 'id': {says}"


@pytest.mark.parametrize(
    ("expr", "result"),
    [
        ("state.wei / 1e18", 12.0),
        ("state.wei > 1e18", True),
        ("state.float", 1e30),
        ("state.lowest", -(2**63)),
        ("[state.lowest, state.lower][0]", -(2**63)),
        ("uint(state.wei)", 12000000000000000000),
        # cel-python keeps the number in what it calls true.
        ("bool(state.id)", True),
    ],
)
def test_what_is_exact_or_calculated_is_a_result(expr: str, result: Any) -> None:
    state = {
        "wei": 12000000000000000000,
        "id": 2**64 - 1,
        "float": 1e30,
        "lowest": -(2**63),
        "lower": -(2**63) - 1,
    }
    found = evaluate_cel_value(expr, state)
    assert (found, type(found)) == (result, type(result))


def test_uint_does_not_pass_on_the_rounded_number() -> None:
    with pytest.raises(CelEvaluationError, match="the result has 12345678901234567891, "):
        evaluate_cel_value("uint(state.id)", {"id": 12345678901234567891})


@pytest.mark.parametrize(
    ("expr", "says"),
    [
        ("int(state.id)", "int() goes from -9223372036854775808 to 9223372036854775807, and 12000000000000000000 is outside of that"),
        ("int(state.lower)", "and -9223372036854776000 is outside of that"),
        ("int(state.huge)", "and inf is outside of that"),
        ("uint(state.lower)", "uint() goes from 0 to 18446744073709551615, and -9223372036854776000 is outside of that"),
        ("9223372036854775807 + 1", "return error for overflow"),
    ],
)
def test_what_stays_an_error(expr: str, says: str) -> None:
    state = {"id": 12000000000000000000, "lower": -(2**63) - 1, "huge": 10**400}
    with pytest.raises(CelEvaluationError) as error:
        evaluate_cel_value(expr, state)
    assert str(error.value).endswith(says)


@pytest.mark.parametrize(
    ("literal", "write"),
    [
        ("12000000000000000000", ". Write 1.2e19 or 12000000000000000000.0"),
        ("-12345678901234567890", ". Write -1.234567890123456789e19 or -12345678901234567890.0"),
        ("1" + "0" * 30, ". Write 1e30 or 1" + "0" * 30 + ".0"),
        ("0x8000000000000000", ". Write 9.223372036854775808e18 or 9223372036854775808.0"),
        ("18446744073709551616u", ". Write 1.8446744073709551616e19 or 18446744073709551616.0"),
        ("1" + "0" * 400, "to 9223372036854775807"),
    ],
)
def test_a_literal_is_an_error_that_says_what_to_write(literal: str, write: str) -> None:
    with pytest.raises(CelValidationError) as error:
        validate_cel_syntax(f"1 == {literal}", effect_path="p")
    assert f"({literal} is too large for CEL, where a whole number " in str(error.value)
    assert f"{write}). Expression: " in str(error.value)
    if ". Write " in write:
        for number in write.removeprefix(". Write ").split(" or "):
            validate_cel_syntax(f"1.0 == {number}", effect_path="p")


def test_the_first_of_two_literals_is_named() -> None:
    with pytest.raises(CelValidationError, match=r"\(20000000000000000000 is too large"):
        validate_cel_syntax("2 == 20000000000000000000 || [30000000000000000000] == []", effect_path="p")
