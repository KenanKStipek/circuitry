"""How a value becomes a text or a number in an expression (#1232), and the
warnings about what only cof can evaluate (#1185).

What both engines give is in the conformance cases ``c1232-*`` and in
electricity's corpus; here is what only cof has.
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
    "input": {"b": True, "s": "abc", "n": 3, "mixed": [True, 2], "spaced": " 12"},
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
    ],
)
def test_no_warning_where_the_result_stays_the_same(
    expr: str, result: bool, caplog: pytest.LogCaptureFixture
) -> None:
    assert evaluate_cel(expr, _STATE) is result
    assert _later(caplog) == []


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
            "inputs": {"b": {"type": "boolean"}, "s": {"type": "string"}, "n": {"type": "integer"}, "any": {}}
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
    ],
)
def test_the_check_does_not_guess(expr: str) -> None:
    assert lint_orchestration(_condition(expr)) == []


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
