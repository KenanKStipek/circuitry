"""One question alone, for each type that a value can be declared with (#1318): what some
value of that type makes of it, the proof has to think possible."""

from __future__ import annotations

import json
from typing import Any

import jsonschema
import pytest

from circuitry.core import cel_eval
from circuitry.core.compiler import compile_orchestration
from circuitry.core.rules_outline import _outline
from circuitry.rules.proof import BROKEN, HOLDS

from .test_proof import say, step, when

POOL: list[Any] = [
    None, True, False, 0, 1, 2, 3, 7, 15, 21, -4, 0.5, 2.5, 7.5, 1e6, 1_234_567, 1_234_568,
    "", "a", "b", "xx", "yes", "x-1", "x-22", "another text", "2027-01-01", "a" * 40,
    [], ["a"], ["a", "b"], ["b"], ["b", "a"], [0.5], [0.5, 0.5], [1, 2, 3], [0] * 8, [{}], [{"id": 1}], [[]],
    {}, {"a": 1}, {"a": 2}, {"a": 2, "b": 3}, {"b": 1}, {"ok": True}, {"ok": False}, {"a": None}, {"a": {}},
    {"l": []}, {"l": [1]}, {"l": ["a", "b"]}, {"l": ["a"]}, {"l": {}}, {"another text": 0},
    {str(n): n for n in range(8)},
]  # fmt: skip
QUESTIONS = [
    "{} != []", "{} == []", "!({} == [])", "{} != ['a']", "{} == ['a']", "{} != [0.5]", "{} != ['a', 'b']",
    "{} != [] && {} != ['a']", "{} != [] && {} != [0.5]", "{} != {{}} && {} != {{'another text': 0}}",
    "{} != [] && size({}) == 1", "{} != ['a'] && size({}) == 1",
    "{} != {{}}", "{} == {{}}", "!({} == {{}})", "{} != {{'a': 1}}", "{} != {{'another text': 0}}",
    "{} != {{}} && {} != {{'a': 1}}", "{} != {{'a': 1}} && size({}) == 1",
    "{} != ''", "{} == 'a'", "{} != 'a'", "{} != 'another text'", "{} != '' && {} != 'another text'",
    "{} != 'x' && {} != 'y' && {} != 'z' && size({}) == 1", "{} in ['a', 'b']", "!({} in ['a', 'b'])",
    "{} > 2", "{} < 2", "{} != 3", "{} == 3", "{} != 0.5 && {} != 7.5", "{} != 1234567",
    "{} != 0.5 && {} != 7.5 && {} != 0.123456789", "{}", "!{}", "{} != true", "!({} == true)", "{} != false",
    "{} == null", "{} != null", "size({}) > 0", "size({}) == 2", "size({}) > 7", "'a' in {}",
    "has({}.a)", "{}.a == 1", "{}.a != 1", "{}.l != []", "{}.l == []", "!({}.l == [])", "{}.l != ['a']",
    "{}.l != {{}}", "{}.ok", "!{}.ok", "{}[0] == 'a'", "{}.startsWith('x')",
]  # fmt: skip
TYPES = ["array", "object", "string", "number", "integer", "boolean"]
SCHEMAS: list[dict[str, Any]] = [
    {}, *({"type": name} for name in TYPES),
    {"type": "array", "items": {"type": "string"}},
    {"type": "array", "items": {"type": "object", "required": ["id"]}},
    {"type": "array", "minItems": 1}, {"type": "array", "maxItems": 2},
    {"type": "object", "properties": {"l": {"type": "array"}}},
    {"type": "object", "properties": {"ok": {"type": "boolean"}}, "required": ["ok"]},
    {"type": "string", "enum": ["a", "b"]}, {"type": "string", "pattern": "^x-[0-9]+$"},
    {"type": "string", "minLength": 30}, {"type": "integer", "minimum": 10},
    {"anyOf": [{"type": "string"}, {"type": "array"}]}, {"type": ["string", "null"]},
]  # fmt: skip
NEVER = {"step": "pay", "at_most": 0}


def _makes_it_true(expr: str, state: dict[str, Any]) -> bool:
    try:
        return cel_eval.evaluate_cel(expr, state)
    except cel_eval.CelEvaluationError:
        return False


def _look_at(path: str, fits: list[Any], *before: Any, **keys: Any) -> None:
    """Each question about *path*, in front of a step that may never run."""
    results = []
    for question in QUESTIONS:
        expr = question.format(*[path] * 4)
        result = say([*before, when(expr, step("pay"))], NEVER, **keys).result
        states = []
        for value in fits:
            state: Any = value
            for name in reversed(path.split(".")[1:]):
                state = {name: state}
            states.append(state)
        can_be = [value for value, state in zip(fits, states, strict=True) if _makes_it_true(expr, state)]
        assert not (result == HOLDS and can_be), (expr, can_be)
        results.append(result)
    assert set(results) != {HOLDS}


@pytest.mark.parametrize("name", TYPES)
def test_an_input_can_be_whatever_its_type_allows(name: str) -> None:
    fits = [value for value in POOL if jsonschema.Draft202012Validator({"type": name}).is_valid(value)]
    _look_at("state.input.v", [*fits, None], interface={"inputs": {"v": {"type": name}}})


@pytest.mark.parametrize("schema", SCHEMAS, ids=json.dumps)
def test_a_model_can_answer_whatever_the_schema_allows(schema: dict[str, Any]) -> None:
    asks = {"type": "prompt", "name": "b", "template": "x", "prompt_type": "json", "schema": schema}
    fits = [value for value in POOL if jsonschema.Draft202012Validator(schema).is_valid(value)]
    _look_at("state.prime.b.value", fits, asks)


@pytest.mark.parametrize(
    "schema", [{"type": "array"}, {"type": "array", "items": {"type": "string"}}], ids=json.dumps
)
def test_a_list_that_isn_t_empty_has_something_in_it(schema: dict[str, Any]) -> None:
    asks = {"type": "prompt", "name": "b", "template": "x", "prompt_type": "json", "schema": schema}
    for expr in ("state.prime.b.value != []", "!(state.prime.b.value == [])"):
        assert say([asks, when(expr, step("pay"))], NEVER).result == BROKEN


@pytest.mark.parametrize("value", POOL, ids=json.dumps)
def test_an_expect_passes_by_what_it_reads_in_the_state_if_the_engine_says_so(value: Any) -> None:
    gives = {"type": "tool", "name": "b", "provider": "shell", "params": {"command": "x", "allowed_commands": ["x"]}}
    gives["params"]["parse"] = "json"
    for question in QUESTIONS:
        expr = question.format(*["state.prime.b.value"] * 4)
        effects = [gives, step("gate", expect=expr)]
        root = compile_orchestration(orch={"effects": effects})
        outline, _, builder = _outline(root, [], root_path=None)
        asks, cell = outline.steps[1].expects, builder.cells[("b",)]  # type: ignore[union-attr]
        assert asks is not None
        said = asks.outcomes((cell.kind_of(value),))
        try:
            passes = cel_eval.evaluate_cel_expect(
                expr, value="y", meta={}, state={"prime": {"b": {"value": value}}}
            )
        except cel_eval.CelEvaluationError:
            passes = False
        assert ("yes" in said) == passes, expr
