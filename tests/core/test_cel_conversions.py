"""How a value becomes a text or a number in an expression (#1232), what counts
with what (#1237), and the warnings about what only cof can evaluate (#1185, #1268).

What both engines give is in the conformance cases ``c1232-*``, ``c1237-*``,
``c1263-*``, ``c1264-*`` and ``c1268-*`` and in electricity's corpus; here is what
only cof has.
"""

from __future__ import annotations

import contextvars
import threading
from pathlib import Path
from typing import Any

import pytest

from circuitry.cli.runtime_shim import RunRequest, run, validate
from circuitry.core import cel_eval
from circuitry.core.cel_eval import (
    CelEvaluationError,
    CelValidationError,
    cel_warnings_of_a_run,
    evaluate_cel,
    evaluate_cel_expect,
    evaluate_cel_names,
    evaluate_cel_value,
    validate_cel_syntax,
)
from circuitry.core.lint import lint_orchestration

_STATE: dict[str, Any] = {
    "input": {"b": True, "s": "abc", "n": 3, "mixed": [True, 2], "spaced": " 12", "day": "2026-01-02"},
}
#: One expression of each kind that works in cof alone, its result and what is wrong.
_OLD_WAYS = [
    ("int(state.input.b)", 1, "aren't numbers"),
    ("double(state.input.b)", 1.0, "aren't numbers"),
    ("uint(state.input.b)", 1, "aren't numbers"),
    ("state.input.b * 2", 2, "aren't numbers"),
    ("7 - state.input.b", 6, "aren't numbers"),
    ("state.input.b + state.input.b", 2, "aren't numbers"),
    ("state.input.b / 2", 0.5, "aren't numbers"),
    ("state.input.b % 2", 1, "aren't numbers"),
    ("'a' * state.input.b", "a", "aren't numbers"),
    ("'%d' % state.input.b", "1", "aren't numbers"),
    ("state.input.mixed.map(x, x * 2)", [2, 4], "aren't numbers"),
    ("state.input.s.exists(x, x == 'a')", True, "exists() goes through its letters"),
    ("state.input.s.exists_one(x, x == 'a')", True, "exists_one() goes through its letters"),
    ("state.input.s.all(x, x == 'a')", False, "all() goes through its letters"),
    ("state.input.s.map(x, x)", ["a", "b", "c"], "map() goes through its letters"),
    ("state.input.s.filter(x, x != 'b')", ["a", "c"], "filter() goes through its letters"),
    ("int(state.input.spaced)", 12, "int() leaves them out"),
    ("int('1_000')", 1000, "int() leaves them out"),
    ("uint('1_0')", 10, "uint() leaves them out"),
    ("double(' 1_0.5')", 10.5, "double() leaves them out"),
    ("0.5 + 1", 1.5, "whole and decimal numbers only with their own kind"),
    ("3.5 - state.input.n", 0.5, "whole and decimal numbers only with their own kind"),
    ("0.5 * 3", 1.5, "whole and decimal numbers only with their own kind"),
    ("(0.5 + 0.5) + 1", 2.0, "whole and decimal numbers only with their own kind"),
    ("0.5 * 3u", 1.5, "whole and decimal numbers only with their own kind"),
    ("1 + 1u", 2, "with and without a 'u'"),
    ("3u - 1", 2, "with and without a 'u'"),
    ("7 / 2u", 3, "with and without a 'u'"),
    ("7u % 2", 1, "with and without a 'u'"),
    ("bool(1)", True, "a number isn't true or false"),
    ("bool(0.0)", False, "a number isn't true or false"),
    ("bool('2')", True, "bool() reads only '1' and '0'"),
    ("bool(null)", False, "bool() makes false of it"),
    ("int(null)", 0, "int() makes 0 of it"),
    ("uint(null)", 0, "uint() makes 0u of it"),
    ("double(null)", 0.0, "double() makes 0.0 of it"),
    ("int('0x1f')", 31, "int() reads only the digits 0 to 9"),
    ("int('-0X1f')", -31, "int() reads only the digits 0 to 9"),
    ("uint('0x1f')", 31, "uint() reads only the digits 0 to 9"),
    ("int('\u0663')", 3, "int() reads only the digits 0 to 9"),
    ("double('\u0663.5')", 3.5, "double() reads only the digits 0 to 9"),
    ("int(b'12')", 12, "Write int(string(x))"),
    ("double(b'1.5')", 1.5, "Write double(string(x))"),
    ("bool(b'1')", True, "Write bool(string(x))"),
    ("string(1, 2)", "1", "string() takes one value"),
    ("int('12', 8)", 12, "int() takes one value"),
    ("timestamp(2026, 1, 2)", "2026-01-02T00:00:00Z", "timestamp() takes one value"),
    ("state.input.n.string()", "3", "Write string(x)"),
    ("'true'.bool()", True, "Write bool(x)"),
    ("(1).type()", "int", "Write type(x)"),
    ("duration('90s') * 2", "PT3M", "Count with its seconds"),
    ("0.5 * duration('90s')", "PT45S", "Count with its seconds"),
    ("duration('90s') / 2", "PT45S", "Count with its seconds"),
    ("duration('90s') / duration('30s')", 3.0, "Count with its seconds"),
    ("-duration('90s')", "-PT1M30S", "duration('0s') - x"),
    ("'%5d' % 1", "    1", "no '%' after a text"),
    ("'%s!' % state.input.s", "abc!", "no '%' after a text"),
    ("timestamp('2026-01-02')", "2026-01-02T00:00:00Z", "a date with a time and a zone"),
    ("timestamp(state.input.day)", "2026-01-02T00:00:00Z", "timestamp(x + 'T00:00:00Z')"),
    ("timestamp('2026-01-02T03:04:05')", "2026-01-02T03:04:05Z", "a date with a time and a zone"),
    ("timestamp('2026-01-02T03:04Z')", "2026-01-02T03:04:00Z", "a date with a time and a zone"),
    ("timestamp('20260102T030405Z')", "2026-01-02T03:04:05Z", "a date with a time and a zone"),
    ("uint(timestamp(5))", 5, "Write uint(int(x))"),
    ("duration('1d')", "PT24H", "Write 24h for 1d"),
    ("duration('1d2h')", "PT26H", "Write 24h for 1d"),
    ("duration(90)", "PT1M30S", "duration(string(x) + 's')"),
    ("duration('2562048h')", "PT2562048H", "at most 292 years"),
    ("['a', ''].filter(i, i)", ["a"], "the condition of filter() gives true or false in CEL"),
    ("[3, 0, null].filter(i, i)", [3], "the condition of filter() gives true or false in CEL"),
    ("['a', ''].exists_one(i, i)", True, "the condition of exists_one() gives true or false"),
    ("getDate(timestamp('2026-01-02T03:04:05Z'))", 2, "Write x.getDate()"),
    ("getSeconds(duration('90s'))", 90, "Write x.getSeconds()"),
    ("contains(state.input.s, 'a')", True, "Write x.contains()"),
    ("state.input.mixed.contains(2)", True, "Write 'a' in x"),
    ("[2, 1].min()", 1, "x.all(b, a <= b)"),
    ("list([1])", [1], "Write x for an x that is a list"),
    ("map({'a': 1})", {"a": 1}, "Write x for an x that is a map"),
]


def _later(caplog: pytest.LogCaptureFixture) -> list[str]:
    return [r.getMessage() for r in caplog.records if "in a later release" in r.getMessage()]


@pytest.mark.parametrize(("expr", "value", "why"), _OLD_WAYS)
def test_what_will_be_an_error_still_works_with_a_warning(
    expr: str, value: Any, why: str, caplog: pytest.LogCaptureFixture
) -> None:
    result = evaluate_cel_value(expr, _STATE)
    assert (result, type(result)) == (value, type(value))
    (warning,) = _later(caplog)
    assert expr in warning
    assert why in warning


@pytest.mark.parametrize(
    "expr",
    [
        "state.input.b == true",
        "state.input.b == 1",
        "state.input.b < 2",
        "state.input.b > false",
        "[4, 5][state.input.b]",
        "(state.input.b ? 1 : 0) * 2",
        "state.input.s + 'd'",
        "state.input.s.contains('a')",
        "'a' in state.input.s",
        "size(state.input.s)",
        "{'a': 1}.exists(k, k == 'a')",
        "int('12') + int(1.9)",
        "double('+1.5e3')",
        "type(state.input.b) == int",
        "string(state.input.b)",
        "1 + 2 * 3 - 4 / 5 % 6",
        "1u + 2u",
        "1.0 / 2.0 + 0.5",
        "double(state.input.n) / 10.0",
        "bool('1') && bool('true')",
        "int('+007') + int('-1')",
        "double('.5') + double('1e3')",
        "'a'.size() + size('a')",
        "timestamp('2026-01-02T03:04:05Z') - duration('90s') + duration('1s')",
        "duration('0s') - duration('90s')",
        "timestamp('2026-01-02t03:04:05.123456789+02:00') < timestamp('2026-01-02 03:04:05Z')",
        "timestamp(0) == timestamp('1970-01-01T00:00:00Z')",
        "timestamp(timestamp(1)).getDate()",
        "duration('-1.5h') + duration('+.5m1.s2ms3us4ns') + duration('0') + duration(duration('1s'))",
        "duration('2562047h47m16s')",
        "[1, 2].filter(i, i == 1 || state.input.b)",
        "['a'].exists_one(i, i.contains('a'))",
        "matches('a', 'a')",
    ],
)
def test_what_cel_has_gets_no_warning(expr: str, caplog: pytest.LogCaptureFixture) -> None:
    evaluate_cel_value(expr, _STATE)
    assert _later(caplog) == []


@pytest.mark.parametrize(
    ("expr", "result"),
    [
        ("state.input.b || int(state.input.b) == 1", True),
        ("type(state.input.b) == int ? state.input.b * 2 == 2 : false", False),
        ("[true, 5].exists(x, x == 5 || x * 2 == 7)", True),
        ("state.input.b || timestamp('2026-01-02') < timestamp(0)", True),
        ("size([1, 2].filter(i, i)) == 2 || state.input.b", True),
    ],
)
def test_no_warning_where_the_result_stays_the_same(
    expr: str, result: bool, caplog: pytest.LogCaptureFixture
) -> None:
    assert evaluate_cel(expr, _STATE) is result
    assert _later(caplog) == []


# --- numbers of two kinds


@pytest.mark.parametrize("one", ["[2.5, 1]", "[1, 2.5]", "[3u, 2.5, 1]"])
def test_the_smallest_of_two_kinds(one: str) -> None:
    """Only cof has ``min()``."""
    assert evaluate_cel_value(f"{one}.min()", {}) == 1


@pytest.mark.parametrize(
    "expr",
    [
        "7 / 10.0",
        "10.0 / 7",
        "7 % 10.0",
        "7u / 10.0",
        "10.0 / 7u",
        "7u % 10.0",
        "7 / (5.0 + 5.0)",
        "7 / 0.0",
        "7 + 10.0",
        "state.input.n / 10.0",
    ],
)
def test_a_whole_and_a_decimal_number_are_an_error_that_says_what_to_write(
    expr: str, caplog: pytest.LogCaptureFixture
) -> None:
    with pytest.raises(CelEvaluationError) as error:
        evaluate_cel_value(expr, _STATE)
    instead = "write int(x)" if "%" in expr else "double(x) for a whole number x"
    assert "a double" in str(error.value)
    assert instead in str(error.value)
    assert _later(caplog) == []


@pytest.mark.parametrize("expr", ["1 + 'a'", "1.5 * [1]", "1 < true", "!1.5", "1.5 % 1.5"])
def test_another_error_does_not_speak_of_the_kinds_of_numbers(expr: str) -> None:
    with pytest.raises(CelEvaluationError) as error:
        evaluate_cel_value(expr, {})
    assert "kind" not in str(error.value)


@pytest.mark.parametrize("left", ["'a'", "null", "[1]", "int", "duration('1s')"])
def test_only_a_number_divided_by_zero_is_endless(left: str) -> None:
    with pytest.raises(CelEvaluationError, match="cannot apply '/'"):
        evaluate_cel(f"{left} / 0.0 > 1.0", {})


def test_an_endless_number_has_no_whole_one_and_a_guard_sees_it() -> None:
    assert evaluate_cel("false && int(1.0 / 0.0) > 1", {}) is False
    assert evaluate_cel("has(uint(1.0 / 0.0))", {}) is False
    assert evaluate_cel("false && bool(1.0 / 0.0)", {}) is False


@pytest.mark.parametrize(
    ("expr", "of_cel"),
    [
        ("1.0 + 1.0", "double"),
        ("'a' + 'b'", "string"),
        ("[1] + [2]", "list"),
        ("b'a' + b'b'", "bytes"),
        ("duration('2s') - duration('1s')", "type(duration('1s'))"),
    ],
)
def test_what_an_operator_gives_is_of_a_type_of_cel(expr: str, of_cel: str) -> None:
    assert evaluate_cel(f"type({expr}) == {of_cel}", {}) is True


def test_no_warning_beside_an_error_that_is_there_already(
    caplog: pytest.LogCaptureFixture,
) -> None:
    with pytest.raises(CelEvaluationError, match="cannot apply"):
        evaluate_cel("int(state.input.b) + 'a' == 'b'", _STATE)
    assert _later(caplog) == []


def test_the_warning_has_the_reason_that_decides(caplog: pytest.LogCaptureFixture) -> None:
    evaluate_cel("(state.input.b || int(state.input.b) == 1) && int('1_0') == 10", _STATE)
    (warning,) = _later(caplog)
    assert "int() leaves them out" in warning


def test_the_value_of_the_state_is_not_in_the_warning(caplog: pytest.LogCaptureFixture) -> None:
    evaluate_cel("int(state.input.pin) == 1", {"input": {"pin": "49_61"}})
    (warning,) = _later(caplog)
    assert "49_61" not in warning


def test_expect_and_the_condition_of_a_field_warn_too(caplog: pytest.LogCaptureFixture) -> None:
    assert evaluate_cel_expect("value * 2 == 2", value=True, meta={}, state={}, where="here")
    assert evaluate_cel_names("agree * 2 == 2", {"agree": True}, where="there") is True
    assert [w.split(":")[0] for w in _later(caplog)] == ["here", "there"]


def test_a_form_that_is_being_filled_in_warns_of_nothing(
    caplog: pytest.LogCaptureFixture,
) -> None:
    assert evaluate_cel_names("agree * 2 == 2", {"agree": True}) is True
    assert _later(caplog) == []


def test_a_run_says_it_once_for_each_place(caplog: pytest.LogCaptureFixture) -> None:
    with cel_warnings_of_a_run():
        for where in ("one", "two", "one"):
            evaluate_cel("int(state.input.b) == 1", _STATE, where=where)
    with cel_warnings_of_a_run():
        evaluate_cel("int(state.input.b) == 1", _STATE, where="one")
    assert [w.split(":")[0] for w in _later(caplog)] == ["one", "two", "one"]


@pytest.mark.parametrize(
    ("expr", "says"),
    [
        ("string(null)", "x == null ? '' : string(x)"),
        ("string([1])", "Use size()"),
        ("string({'a': 1})", "a template for the text of the whole map"),
        ("string(type(1))", "type(x) == int"),
    ],
)
def test_the_error_of_string_says_what_to_write(expr: str, says: str) -> None:
    with pytest.raises(CelEvaluationError) as error:
        evaluate_cel_value(expr, {})
    assert says in str(error.value)


@pytest.mark.parametrize(
    "number", ["9223372036854775808", "-9223372036854775809", "0x8000000000000000", "18446744073709551616u"]
)
def test_a_number_that_is_too_large_is_an_error_of_the_check(number: str) -> None:
    with pytest.raises(CelValidationError, match=f"{number} is too large for CEL"):
        validate_cel_syntax(f"true || 1 == {number}", effect_path="p")


@pytest.mark.parametrize(
    "number",
    ["9223372036854775807", "-9223372036854775808", "0x7FFFFFFFFFFFFFFF", "18446744073709551615u"],
)
def test_the_largest_numbers_are_none(number: str) -> None:
    validate_cel_syntax(f"1 == {number}", effect_path="p")
    validate_cel_syntax("'99999999999999999999' == 'a'", effect_path="p")


@pytest.mark.parametrize(
    ("expr", "says"),
    [
        ("int('abc')", "int() reads only a whole number in a text, such as '12'"),
        ("int('9223372036854775808')", "to 9223372036854775807"),
        ("uint('-1')", "from 0 to 18446744073709551615"),
        ("double('abc')", "double() reads only a number in a text, such as '1.5'"),
        ("bool('yes')", "bool() reads only a text such as 'true' or 'false'"),
        ("duration('90')", "duration() reads only numbers with a unit in a text, such as '90s'"),
        ("timestamp('abc')", "such as '2026-01-02T03:04:05Z'"),
        ("timestamp('P1D')", "such as '2026-01-02T03:04:05Z'"),
        ("timestamp('P99999999Y')", "such as '2026-01-02T03:04:05Z'"),
        ("timestamp('2026-01-01/2026-02-01')", "such as '2026-01-02T03:04:05Z'"),
        ("timestamp('0001-01-01T00:00:00+01:00')", "such as '2026-01-02T03:04:05Z'"),
        ("timestamp(253402300800)", "from the year 1 to the year 9999"),
        ("'a'.matches('(b')", "matches() can't read the pattern '(b': missing )"),
    ],
)
def test_the_error_says_what_can_be_read(
    expr: str, says: str, capfd: pytest.CaptureFixture[str]
) -> None:
    with pytest.raises(CelEvaluationError) as error:
        evaluate_cel_value(expr, {})
    assert says in str(error.value)
    assert "overflow" not in str(error.value)
    assert capfd.readouterr().err == ""  # RE2 has a log of its own.


# --- the text of true and false, which was Python's


def _changed(caplog: pytest.LogCaptureFixture) -> list[str]:
    return [r.getMessage() for r in caplog.records if "no longer 'True'" in r.getMessage()]


@pytest.mark.parametrize("strict", [False, True])
@pytest.mark.parametrize(
    ("expr", "result"),
    [
        ("string(state.input.b) == 'True'", False),
        ("string(state.input.b) == 'False'", False),
        ("'True' != string(state.input.b)", True),
        ("string(state.input.b) in ['yes', 'True']", False),
        ("'True' in [true, false].map(x, string(x))", False),
        ("string(string(1 == 1)) == state.input.python", False),
        ("(state.input.b ? string(state.input.b) : '') == 'True'", False),
    ],
)
def test_a_comparison_with_the_text_of_python_warns(
    expr: str, result: bool, strict: bool, caplog: pytest.LogCaptureFixture
) -> None:
    state = {"input": {**_STATE["input"], "python": "True"}}
    assert evaluate_cel(expr, state, strict=strict, where="here") is result
    (warning,) = _changed(caplog)
    assert warning.startswith("here: ")
    assert expr in warning
    assert _later(caplog) == []


@pytest.mark.parametrize(
    "expr",
    [
        "state.input.python == 'True'",
        "string(state.input.python) == 'True'",
        "state.input.python in ['True']",
        "string(state.input.b) == 'true'",
        "string(state.input.b) == string(1 == 2)",
        "string(state.input.b) in ['true', 'false']",
        "string(state.input.b) in {'a': 1}",
        # Compares, but not the text of a true.
        "string(state.input.b).contains('T') || state.input.python == 'True'",
        "state.input.python != 'True' || string(state.input.b).contains('T')",
        # Right with any release and either value.
        "string(state.input.b) == 'true' || string(state.input.b) == 'True'",
        "string(state.input.b) in ['true', 'True']",
    ],
)
def test_no_other_comparison_does(expr: str, caplog: pytest.LogCaptureFixture) -> None:
    evaluate_cel(expr, {"input": {**_STATE["input"], "python": "True"}})
    assert [r.getMessage() for r in caplog.records] == []


def test_the_text_of_true_is_still_a_text() -> None:
    assert evaluate_cel("type(string(state.input.b)) == string", _STATE) is True


def test_the_comparison_warns_where_it_ends_in_an_error_now(
    caplog: pytest.LogCaptureFixture,
) -> None:
    with pytest.raises(CelEvaluationError, match="index out of range"):
        evaluate_cel_value("string(state.input.b) == 'True' ? 1 : [1][5]", _STATE)
    assert len(_changed(caplog)) == 1


def test_one_warning_does_not_hide_the_other(caplog: pytest.LogCaptureFixture) -> None:
    """The first pass meets one of them, and the second one the other."""
    expr = "state.input.n == 0 ? int(state.input.b) == 1 : string(state.input.b) == 'True'"
    with cel_warnings_of_a_run():
        for n in (0, 1, 0, 1):
            evaluate_cel(expr, {"input": {"n": n, "b": True}}, where="here")
    assert (len(_later(caplog)), len(_changed(caplog))) == (1, 1)


# --- in a whole run


def _run(tmp_path: Path, document: str, **request: Any) -> None:
    path = tmp_path / "d.yaml"
    path.write_text(document, encoding="utf-8")
    result = run(
        RunRequest(path, None, None, dry_run=False, validate_only=False, **request)
    )
    assert result.ok, result.error


def test_a_run_names_the_step_once_however_many_passes(
    tmp_path: Path, caplog: pytest.LogCaptureFixture
) -> None:
    document = """
name: d
effects:
  - type: loop
    name: outer
    flow: tree
    each: {in: input.items, as: x}
    body:
      - type: tool
        name: sum
        provider: cel
        params: {expr: "(state.x > 0) + 1"}
        expect: "value * (value > 0) > 0"
      - type: if
        if: {mode: cel, expr: "int(state.x > 0) == 1"}
        then: []
  - type: loop
    name: again
    max_iterations: 3
    while: {mode: cel, expr: "state.iter.count + true < 3"}
    body: [{type: tool, name: one, provider: cel, params: {expr: "1"}}]
  - type: if
    name: gate
    if: {mode: cel, expr: "'ab'.all(c, c != 'x')"}
    then: []
  - type: tool
    name: form
    provider: ask
    params:
      fields:
        agree: {type: boolean, default: true}
        why: {when: "agree * 1 == 1", default: because}
"""
    _run(tmp_path, document, initial_state={"input": {"items": [1, 2, 3, 4]}})
    assert sorted(w.split(": the expression")[0] for w in _later(caplog)) == [
        "'when' of field 'why' of tool 'prime.form'",
        "expect of tool 'prime.outer.sum'",
        "if 'prime.gate'",
        "if without a name in 'prime.outer'",
        "tool 'prime.outer.sum'",
        "while of loop 'prime.again'",
    ]


def test_a_run_names_each_place_that_compares_with_the_text_of_python(
    tmp_path: Path, caplog: pytest.LogCaptureFixture
) -> None:
    document = """
name: d
effects:
  - type: loop
    name: outer
    each: {in: input.items, as: x}
    body:
      - type: tool
        name: sum
        provider: cel
        params: {expr: "string(state.x > 0) == 'True'", strict: true}
        expect: "string(value) != 'True'"
      - type: if
        name: gate
        if: {mode: cel, expr: "string(state.x > 0) in ['True']", strict: true}
        then: []
  - type: loop
    name: again
    max_iterations: 3
    while: {mode: cel, expr: "string(state.iter.count < 3) != 'True'"}
    body: [{type: tool, name: one, provider: cel, params: {expr: "1"}}]
  - type: tool
    name: form
    provider: ask
    params:
      fields:
        agree: {type: boolean, default: true}
        why: {when: "string(agree) == 'True'", default: because}
"""
    _run(tmp_path, document, initial_state={"input": {"items": [1, 2, 3]}})
    assert [w.split(": the expression")[0] for w in _changed(caplog)] == [
        "tool 'prime.outer.sum'",
        "expect of tool 'prime.outer.sum'",
        "if 'prime.outer.gate'",
        "while of loop 'prime.again'",
        "'when' of field 'why' of tool 'prime.form'",
    ]


def test_two_branches_at_the_same_moment_say_it_once(
    caplog: pytest.LogCaptureFixture, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Both have looked, and neither has said it yet."""
    both_looked = threading.Barrier(2, timeout=20)

    def looked(warning: object) -> bool:
        both_looked.wait()
        return False

    monkeypatch.setattr(cel_eval, "_was_said", looked)
    with cel_warnings_of_a_run():
        branches = [
            threading.Thread(
                target=contextvars.copy_context().run,
                args=(lambda: evaluate_cel("int(true) == 1", {}, where="w"),),
            )
            for _ in range(2)
        ]
        for branch in branches:
            branch.start()
        for branch in branches:
            branch.join(timeout=30)
            assert not branch.is_alive(), "the evaluation never came to an end"
    assert len(_later(caplog)) == 1


# --- before the run


def _condition(expr: str) -> dict[str, Any]:
    return {
        "name": "d",
        "interface": {
            "inputs": {
                "b": {"type": "boolean"},
                "s": {"type": "string"},
                "n": {"type": "integer"},
                "f": {"type": "number"},
                "any": {},
            }
        },
        "effects": [{"type": "if", "name": "gate", "if": {"mode": "cel", "expr": expr}, "then": []}],
    }


@pytest.mark.parametrize(
    ("expr", "why"),
    [
        ("int(true) == 1", "aren't numbers"),
        ("int(state.input.b) == 1", "aren't numbers"),
        ("double((state.prime.x.value == 'a')) > 0.5", "aren't numbers"),
        ("(state.input.n > 1) + (state.input.n > 2) == 2", "aren't numbers"),
        ("2 * !state.prime.x.value == 2", "aren't numbers"),
        ("has(state.input.n) * 1 == 1", "aren't numbers"),
        ("'a' * true == 'a'", "aren't numbers"),
        ("state.input.b * state.input.s == 'a'", "aren't numbers"),
        ("(state.input.n == 1 ? true : state.input.b) % 2 == 0", "aren't numbers"),
        ("[1, 2].exists(x, (x > 1) * 2 == 2)", "aren't numbers"),
        ("state.input.s.exists(c, c == 'a')", "exists() goes through its letters"),
        ("size('abc'.map(c, c)) == 3", "map() goes through its letters"),
        ("int(' 12') == 12", "int() leaves them out"),
        ("double('1_0.5') == 10.5", "double() leaves them out"),
        ("0.5 + 1 > 1.0", "only with their own kind"),
        ("0.5 * state.input.n > 1.0", "only with their own kind"),
        ("0.5 * -size(state.input.any) > 1.0", "only with their own kind"),
        ("1 + 1u == 2", "with and without a 'u'"),
        ("state.input.n / uint(state.input.any) == 2", "with and without a 'u'"),
        ("bool(state.input.n)", "a number isn't true or false"),
        ("bool(state.input.f)", "a number isn't true or false"),
        ("bool('2')", "bool() reads only '1' and '0'"),
        ("int(null) == 0", "int() makes 0 of it"),
        ("int('0x1f') == 31", "int() reads only the digits 0 to 9"),
        ("string(1, 2) == '1'", "string() takes one value"),
        ("state.prime.x.value.string() == '1'", "Write string(x)"),
        ("duration('1s') * 2 > duration('1s')", "Count with its seconds"),
        ("-duration('1s') < duration('1s')", "duration('0s') - x"),
        ("'%5d' % state.input.n == '1'", "no '%' after a text"),
        ("timestamp('2026-01-02') < timestamp('2026-01-03T00:00:00Z')", "a time and a zone"),
        ("duration('1d') > state.prime.x.value", "Write 24h for 1d"),
        ("duration(size(state.input.any)) > state.prime.x.value", "duration(string(x) + 's')"),
        ("size(state.input.any.filter(i, state.input.s)) == 1", "the condition of filter()"),
        ("state.input.any.exists_one(i, size(i))", "the condition of exists_one()"),
        ("getDate(state.prime.x.value) == 2", "Write x.getDate()"),
        ("contains(state.input.s, 'a')", "Write x.contains()"),
        ("state.input.any.min() == 1", "x.all(b, a <= b)"),
        ("list(state.input.any) == [1]", "Write x for an x that is a list"),
    ],
)
def test_the_check_warns_where_the_expression_shows_it(expr: str, why: str) -> None:
    (found,) = lint_orchestration(_condition(expr))
    assert why in found
    assert expr in found
    assert "in a later release" in found
    assert (found.code, found.place) == ("deprecated", "effects[0].if.expr")  # type: ignore[attr-defined]


@pytest.mark.parametrize(
    "expr",
    [
        "int(state.input.n) == 1",
        "int(state.input.any) == 1",
        "state.prime.x.value * 2 == 2",
        "state.input.any.exists(x, x == 'a')",
        "state.input.b == 1",
        "state.input.b + 'a' == 'a'",
        "'a' - state.input.b == 'a'",
        "state.input.b / state.input.s == 'a'",
        "'a' % state.input.b == 'a'",
        "(state.input.b ? 1 : 0) * 2 == 2",
        "[1].exists(state, state.input.b * 2 == 2)",
        "int('12') == 12",
        "string(state.input.any) == 'True'",
        "string(state.input.b) == 'true'",
        "state.input.s == 'True'",
        "int(true",
        "state.input.n / 10 == 0",
        "state.input.n / state.input.any == 0",
        "state.input.any / 10.0 > 0.5",
        "double(state.input.n) / 10.0 > 0.5",
        "double(state.input.f) / 10.0 > 0.5",
        "state.input.f / state.input.f > 0.5",
        "state.input.f > 0.5",
        "bool(state.input.any)",
        "bool('1')",
        "int('abc') == 1",
        "state.input.s % state.input.n == 'a'",
        "duration('1s') + duration('1s') > duration('1s')",
        "[1.5].exists(state, state.input.n / 1.5 > 1.0)",
        "state.input.n >= 0.8",
        "state.input.f >= 1",
        "timestamp('2026-01-02T00:00:00Z') < timestamp(state.input.s)",
        "timestamp('abc') < timestamp(0)",
        "timestamp('PT1H') < timestamp(0)",
        "timestamp('P99999999Y') < timestamp(0)",
        "timestamp('2026-01-01/2026-02-01') < timestamp(0)",
        "duration('24h') > duration(state.input.s)",
        "duration('90') > duration('1s')",
        "size(state.input.any.filter(i, i.ok)) == 1",
        "size(state.input.any.filter(i, i > 1 && state.input.b)) == 1",
        "state.input.any.exists_one(i, i.contains('a'))",
        "[1].filter(state, state.input.n) == [1]",
        "state.input.s.contains('a')",
        "size(state.input.any) == 1",
    ],
)
def test_the_check_does_not_guess(expr: str) -> None:
    assert lint_orchestration(_condition(expr)) == []


@pytest.mark.parametrize(
    ("expr", "says"),
    [
        ("state.input.n / 10.0 > 0.5", "cannot apply '/' to an int and a double"),
        ("10.0 / state.input.n > 0.5", "cannot apply '/' to a double and an int"),
        ("size(state.input.any) / 2.0 > 0.5", "cannot apply '/' to an int and a double"),
        ("[1].size() / 2.0 > 0.4", "cannot apply '/' to an int and a double"),
        ("state.input.n * 2 / 10.0 > 0.5", "cannot apply '/' to an int and a double"),
        ("1u / 2.0 > 0.5", "cannot apply '/' to a uint and a double"),
        ("state.input.n % 2.0 > 0.5", "write int(x) for a decimal x"),
        ("1 + 0.5 > 1.0", "cannot apply '+' to an int and a double"),
    ],
)
def test_the_check_names_an_error_that_the_numbers_make(expr: str, says: str) -> None:
    (found,) = lint_orchestration(_condition(expr))
    assert f"{expr!r} has a mistake: " in found
    assert says in found
    assert found.code == "wrong-type"  # type: ignore[attr-defined]
    with pytest.raises(CelEvaluationError) as error:
        evaluate_cel(expr, {"input": {"n": 3, "any": [1]}})
    assert says in str(error.value)


@pytest.mark.parametrize(
    ("expr", "says"),
    [
        ("state.input.f / 10.0 > 0.5", "Write double(x) for such an x"),
        ("state.input.f * 2 > 1", "Write double(x) for such an x"),
        ("1 - state.input.f > 1", "Write double(x) for such an x"),
        ("state.input.f % 2 == 1", "write int(x) for such an x"),
    ],
)
def test_the_check_says_that_a_number_can_be_whole_or_decimal(expr: str, says: str) -> None:
    (found,) = lint_orchestration(_condition(expr))
    assert "a value of type number can be whole or decimal" in found
    assert says in found


@pytest.mark.parametrize(
    "expr",
    [
        "string(state.input.b) == 'True'",
        "'True' == string(1 == 1)",
        "string(state.input.b) != \"True\"",
    ],
)
def test_the_check_warns_of_a_comparison_with_the_text_of_python(expr: str) -> None:
    (found,) = lint_orchestration(_condition(expr))
    assert "never 'True'. Compare it with 'true'" in found
    assert found.code == "no-effect"  # type: ignore[attr-defined]


def test_the_check_looks_at_every_place_that_has_an_expression(tmp_path: Path) -> None:
    path = tmp_path / "d.yaml"
    path.write_text(
        """
name: d
effects:
  - type: loop
    name: again
    max_iterations: 1
    while: {mode: cel, expr: "int(true) == 1"}
    body:
      - type: tool
        name: one
        provider: cel
        params: {expr: "int(true)"}
        expect: "int(true) == 1"
      - type: tool
        name: two
        provider: cel
        params: {expr: "1"}
        expect: {mode: cel, expr: "int(true) == 1"}
finally:
  - type: tool
    name: form
    provider: ask
    params:
      fields:
        agree: {type: boolean, default: true}
        why: {when: "agree * 1 == 1", default: because}
""",
        encoding="utf-8",
    )
    report = validate(path)
    assert report["ok"], report["errors"]
    said = [p for p in report["problems"] if "in a later release" in p["message"]]
    assert [p["document_path"] for p in said] == [
        "effects[0].while.expr",
        "effects[0].body[0].expect",
        "effects[0].body[0].params.expr",
        "effects[0].body[1].expect.expr",
        "finally[0].params.fields.why.when",
    ]
