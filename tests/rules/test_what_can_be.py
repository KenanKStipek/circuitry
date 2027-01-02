"""What a way through a document may claim (#1318): a value that its step can give, and that
fits what the same value has answered before; a failure that a run comes to. A rule that
holds and is called broken would stop a document that is right."""

from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest
import yaml

from circuitry.rules.proof import BROKEN, HOLDS, UNDECIDED

from .test_proof import (
    AFTER,
    AFTER_YES,
    IS_YES,
    ask,
    cel,
    group,
    loop,
    parsed,
    say,
    step,
    way,
    when,
)

ASKS, PAY = ask("approve", "yes", "no"), step("pay")
NEVER: dict[str, Any] = {"step": "pay", "at_most": 0}
ON = {"on_error": "continue"}
LOG = {"type": "yield", "name": "log", "template": "done"}
#: The step that most of the questions here are about.
VALUE, ERROR, CODE = "state.prime.b.value", "state.prime.b.meta.error", "state.prime.b.meta.exit_code"


def made(name: str, expr: str, **keys: Any) -> dict[str, Any]:
    """A step that works *expr* out."""
    return {**cel(expr, **keys), "name": name}


def passes(name: str, path: str) -> dict[str, Any]:
    return {"type": "yield", "name": name, "template": f"{{{{{path}}}}}"}


def tool(name: str, provider: str, **params: Any) -> dict[str, Any]:
    return {"type": "tool", "name": name, "provider": provider, "params": params}


def question(**params: Any) -> dict[str, Any]:
    return tool("b", "ask", question="Ship {{input.version}}?", **params)


def form(**fields: Any) -> dict[str, Any]:
    return tool("b", "ask", fields=fields)


def answers(schema: dict[str, Any], kind: str = "json") -> dict[str, Any]:
    return {"type": "prompt", "name": "b", "prompt_type": kind, "schema": schema, "template": "?"}


def each(path: str, *body: Any, **keys: Any) -> dict[str, Any]:
    return loop(*body, each={"in": path, "as": "item"}, **keys)


def after(expr: str) -> dict[str, Any]:
    return {"step": "pay", "only_after": "b", "when": expr}


def is_said(result: str, steps: list[Any], rule: dict[str, Any], **keys: Any) -> None:
    found = say(steps, rule, **keys)
    assert found.result == result, [" ".join(line) for line in found.way]


# -- what is passed on, or worked out [REDACTED]


THE_ERROR = tool("j", "json", mode="parse", input="{{prime.approve.value}}") | ON


@pytest.mark.parametrize(
    "steps",
    [
        pytest.param([made("ok", IS_YES), made("v", "state.prime.ok.value"), when("state.prime.v.value", PAY)], id="cel, cel"),
        pytest.param([passes("a", "prime.approve.value"), when("state.prime.a.value == 'yes'", PAY)], id="a yield"),
        pytest.param(
            [
                passes("a", "prime.approve.value"), passes("c", "prime.a.value"), passes("d", "prime.c.value"),
                when("state.prime.d.value == 'yes'", PAY),
            ],
            id="three yields",
        ),
        pytest.param(
            [
                tool("j", "regex", mode="search", pattern="yes", input="{{prime.approve.value}}"),
                made("v", "state.prime.j.value"), when("state.prime.v.value != null", PAY),
            ],
            id="regex, cel",
        ),
        pytest.param([THE_ERROR, when("state.prime.j.meta.error == null", PAY)], id="whether it can be read"),
        pytest.param(
            [made("list", f"{IS_YES} ? [1] : []"), each("prime.list.value", PAY)], id="a list made of it",
        ),
        pytest.param(
            [made("list", f"{IS_YES} ? [1] : []"), each("prime.list.value", PAY, flow="tree")],
            id="a list made of it, all at once",
        ),
        pytest.param(
            [
                made("list", f"{IS_YES} ? [1] : []"), made("same", "state.prime.list.value"),
                each("prime.same.value", PAY),
            ],
            id="a list made of a list made of it",
        ),
        pytest.param(
            [made("list", "[state.prime.approve.value]"), each("prime.list.value", when("state.item == 'yes'", PAY))],
            id="what is in a list made of it",
        ),
    ],
)  # fmt: skip
def test_what_an_answer_is_passed_on_through_is_no_other_answer(steps: list[Any]) -> None:
    """These are right. That isn't proven, but they aren't called broken either."""
    is_said(UNDECIDED, [ASKS, *steps], AFTER_YES)


def test_an_answer_goes_into_used_documents_and_out_again(tmp_path: Path) -> None:
    def document(name: str, kind: str, expr: str) -> dict[str, Any]:
        inner = {
            "interface": {"inputs": {"ok": {"type": kind}}, "outputs": {"said": "prime.out.value"}},
            "effects": [when(expr, PAY), passes("out", "input.ok")],
        }
        (tmp_path / f"{name}.yml").write_text(yaml.safe_dump(inner))
        return {"type": "use", "name": name, "path": f"{name}.yml"}

    ship = document("ship", "boolean", "state.input.ok") | {"inputs": {"ok": {"from": "prime.ok.value"}}}
    is_said(UNDECIDED, [ASKS, made("ok", IS_YES), ship], AFTER_YES, folder=tmp_path)
    ship = document("ship", "string", "state.input.ok == 'yes'")
    ship["inputs"] = {"ok": {"from": "prime.a.value"}}
    is_said(UNDECIDED, [ASKS, passes("a", "prime.approve.value"), ship], AFTER_YES, folder=tmp_path)
    first = document("first", "string", "state.input.ok == 'never'")
    first["inputs"] = {"ok": {"from": "prime.approve.value"}}
    later = when("state.prime.first.value.said == 'yes'", PAY)
    is_said(UNDECIDED, [ASKS, first, later], AFTER_YES, folder=tmp_path)
    # What comes out is a text. Nothing says that it can be something else.
    for odd in ("== null", "== 3"):
        later = when(f"state.prime.first.value.said {odd}", step("late"))
        is_said(UNDECIDED, [ASKS, first, later], {"step": "late", "at_most": 0}, folder=tmp_path)
    always = {"step": "pay", "always": True}
    asks = when("state.prime.first.value != null", step("x", **ON))
    is_said(UNDECIDED, [step("approve", **ON), first | ON, asks, PAY], always, folder=tmp_path)
    # Without the answer, it can be whatever the person says.
    ship["inputs"] = {"ok": {"from": "input.ok"}}
    found = way([ASKS, ship], AFTER_YES, folder=tmp_path)
    assert found[2:4] == ['ship: input.ok is "yes"', "ship the condition is true"]


def test_what_a_used_document_is_given(tmp_path: Path) -> None:
    def ship(expr: str, **keys: Any) -> dict[str, Any]:
        inner = {"interface": {"inputs": {"x": {}}}, "effects": [when(expr, PAY)]}
        (tmp_path / "ship.yml").write_text(yaml.safe_dump(inner))
        return {"type": "use", "name": "ship", "path": "ship.yml", **keys}

    says = parsed("b")
    five = ship("state.input.x == 5", inputs={"x": {"from": "prime.b.value"}})
    is_said(BROKEN, [says, five], NEVER, folder=tmp_path)
    # As JSON, it is a text.
    five = ship("state.input.x == 5", inputs={"x": {"from": "prime.b.value", "as": "json"}})
    is_said(UNDECIDED, [says, five], NEVER, folder=tmp_path)
    # Nothing is given, so nothing is there.
    is_said(HOLDS, [ship("state.input.x == 5")], NEVER, folder=tmp_path)
    is_said(BROKEN, [ship("!has(state.input.x)")], NEVER, folder=tmp_path)


def test_a_schema_of_cel_limits_what_it_passes_on() -> None:
    other = when("state.prime.ok.value == 'x'", PAY)
    is_said(BROKEN, [step("b"), cel(VALUE), other], NEVER)
    is_said(UNDECIDED, [step("b"), cel(VALUE, schema={"enum": ["y"]}), other], NEVER)


def test_a_yield_can_have_inputs_of_its_own() -> None:
    said = passes("said", "item") | {"inputs": {"item": "fixed"}}
    steps = each("input.all", said, when("state.prime.said.value == 'x'", PAY))
    is_said(UNDECIDED, [steps], NEVER)
    is_said(BROKEN, [each("input.all", passes("said", "item"), steps["body"][1])], NEVER)


def test_what_is_passed_on_is_as_limited_as_its_source() -> None:
    said, again = passes("said", "prime.approve.value"), "state.prime.said.value == '{}'"
    is_said(BROKEN, [ASKS, said, when(again.format("no"), PAY)], NEVER)
    is_said(UNDECIDED, [ASKS, said, when(again.format("perhaps"), PAY)], NEVER)
    # A program can say that.
    is_said(BROKEN, [step("approve"), said, when(again.format("perhaps"), PAY)], NEVER)
    asks = when("state.prime.approve.value == state.prime.other.value", PAY)
    is_said(UNDECIDED, [ASKS, ask("other", "maybe"), asks], NEVER)


def test_nobody_knows_what_a_step_makes_of_another_value() -> None:
    """Whether it can be so, would take the inverse of what it does."""
    count = made("n", "size(state.prime.b.value)")
    is_said(UNDECIDED, [parsed("b"), count, when("state.prime.n.value == 'three'", PAY)], NEVER)
    # But the JSON in a text of a program is any.
    read = tool("n", "json", mode="parse", input="{{prime.b.value}}")
    is_said(BROKEN, [step("b"), read, when("state.prime.n.value.ok == true", PAY)], NEVER)
    is_said(BROKEN, [step("b"), read, each("prime.n.value", PAY)], NEVER)


def test_which_tools_work_something_out() -> None:
    """Each that only reads its own params, but for those that say something new each time."""
    from circuitry.core.rules_outline import _WORK_IT_OUT
    from circuitry.plugins.capabilities import PLUGIN_CAPABILITIES
    from circuitry.plugins.factory import PLUGIN_REGISTRY

    only_params = {*PLUGIN_REGISTRY} - {*PLUGIN_CAPABILITIES}
    assert only_params - {"clock", "process_list", "system_info", "uuid"} == {*_WORK_IT_OUT}


def test_a_step_that_works_something_out_fails_each_time_or_never() -> None:
    always = {"step": "pay", "always": True}
    for works in (made("n", f"{VALUE} == 'a' ? 1 : 0"), tool("n", "math", expression="1 + 1")):
        is_said(UNDECIDED, [step("b", **ON), works, PAY], always)
        is_said(HOLDS, [step("b", **ON), works | ON, PAY], always)


def test_what_works_with_the_value_of_a_failed_step_may_fail_as_well() -> None:
    """After a failure there is null, and that is no JSON. So nothing is paid."""
    after_b = {"step": "pay", "only_after": "b"}
    read = tool("n", "json", mode="parse", input="{{prime.b.value}}")
    is_said(UNDECIDED, [step("b", **ON), read, PAY], after_b)
    is_said(UNDECIDED, [step("b", **ON), group("g", read, PAY, **ON)], after_b)
    # These go on all the same.
    is_said(BROKEN, [step("b", **ON), read | ON, PAY], after_b)
    is_said(BROKEN, [step("b", **ON), passes("n", "prime.b.value"), PAY], after_b)
    is_said(BROKEN, [step("b", **ON), made("n", VALUE), PAY], after_b)
    # And with another value there is nothing wrong.
    is_said(BROKEN, [step("b", **ON), step("c"), read | {"params": {"mode": "parse", "input": "{{prime.c.value}}"}}, PAY], after_b)


def test_a_way_only_has_the_values_that_something_asks_for() -> None:
    asks = when(f"{VALUE} == 'x'", step("other"), **{"else": [step("more")]})
    steps = [step("b"), when("state.input.now == 'yes'", PAY, **{"else": [asks, PAY | {"name": "late"}]})]
    assert way(steps, NEVER) == ['input.now is "yes"', "if the condition is true", "pay runs"]
    asks["then"] = [PAY]
    assert way(steps, NEVER) == ["b runs", 'input.now is "yes"', "if the condition is true", "pay runs"]


# -- what a question, a form or a schema lets through [REDACTED]


@pytest.mark.parametrize(
    ("result", "asks", "expr", "rule"),
    [
        (HOLDS, question(type="boolean"), f"{VALUE} != false", after("value == true")),
        (HOLDS, question(type="boolean"), VALUE, after("value == true")),
        (BROKEN, question(type="boolean"), "true", after("value == true")),
        (HOLDS, question(type="integer", min=1, max=5), f"{VALUE} > 5", NEVER),
        (BROKEN, question(type="integer", min=1, max=5), f"{VALUE} > 4", NEVER),
        (HOLDS, question(type="number"), f"{VALUE} == 'all'", NEVER),
        (HOLDS, question(), f"{VALUE} == ''", NEVER),
        (BROKEN, question(), f"{VALUE} == 'x'", NEVER),
        (BROKEN, question(options=["a", "b"], other=True), f"{VALUE} == 'x'", NEVER),
        (HOLDS, question(options=["a", "b"], type="array"), f"size({VALUE}) == 0", NEVER),
        (BROKEN, question(options=["a", "b"], type="array", required=False), f"size({VALUE}) == 0", NEVER),
        (BROKEN, question(options=["a", "b"], type="array"), f"size({VALUE}) == 2", NEVER),
        (HOLDS, question(options=["a", "b"], type="array"), f"size({VALUE}) == 3", NEVER),
        (BROKEN, question(format="date"), f"{VALUE} == '2026-12-30'", NEVER),
        (UNDECIDED, question(format="date"), f"{VALUE} == 'tomorrow'", NEVER),
        # Only the run knows what there is to choose from.
        (UNDECIDED, question(options="{{input.all}}"), f"{VALUE} == 'x'", NEVER),
        (HOLDS, form(ok={"type": "boolean"}, why={}), f"{VALUE}.ok != false", after("value.ok == true")),
        (BROKEN, form(ok={"type": "boolean"}, why={}), "true", after("value.ok == true")),
        (HOLDS, form(what={"options": ["keep", "change"]}), f"{VALUE}.what != 'keep'", after("value.what == 'change'")),
        (
            BROKEN, form(what={"options": ["keep", "change", "drop"]}),
            f"{VALUE}.what != 'keep'", after("value.what == 'change'"),
        ),
        # Why, is only asked after a change.
        (
            UNDECIDED, form(what={"options": ["keep", "change"]}, why={"when": "what == 'change'"}),
            f"{VALUE}.what == 'keep' && {VALUE}.why == 'x'", NEVER,
        ),
        (
            BROKEN, form(what={"options": ["keep", "change"]}, why={"when": "what == 'change'"}),
            f"{VALUE}.what == 'change' && {VALUE}.why == 'x'", NEVER,
        ),
    ],
)  # fmt: skip
def test_what_somebody_can_answer(result: str, asks: Any, expr: str, rule: dict[str, Any]) -> None:
    is_said(result, [asks, when(expr, PAY)], rule)


VERDICT = {
    "type": "object", "required": ["verdict", "score"],
    "properties": {
        "verdict": {"enum": ["approve", "reject"]},
        "score": {"type": "integer", "minimum": 1, "maximum": 10},
    },
}  # fmt: skip
LIST = {"type": "array", "minItems": 1, "maxItems": 3}


@pytest.mark.parametrize(
    ("result", "schema", "expr", "rule"),
    [
        (HOLDS, VERDICT, f"{VALUE}.verdict != 'reject'", after("value.verdict == 'approve'")),
        (BROKEN, VERDICT, "true", after("value.verdict == 'approve'")),
        (HOLDS, VERDICT, f"{VALUE}.verdict == 'maybe'", NEVER),
        (HOLDS, VERDICT, f"{VALUE}.score > 10", NEVER),
        (BROKEN, VERDICT, f"{VALUE}.score > 9", NEVER),
        (HOLDS, VERDICT, f"{VALUE}.score >= 7", after("value.score > 6")),
        (BROKEN, VERDICT, f"{VALUE}.score >= 7", after("value.score >= 8")),
        (HOLDS, LIST, f"size({VALUE}) == 0 || size({VALUE}) > 3", NEVER),
        (BROKEN, LIST, f"size({VALUE}) > 2", NEVER),
        (HOLDS, {"const": 3}, f"{VALUE} != 3", NEVER),
    ],
)
def test_what_a_schema_lets_through(result: str, schema: Any, expr: str, rule: dict[str, Any]) -> None:
    is_said(result, [answers(schema), when(expr, PAY)], rule)


@pytest.mark.parametrize("inside", [True, False, {}, {"type": "string"}], ids=str)
def test_a_schema_inside_of_one_can_be_true_or_false(inside: Any, tmp_path: Path) -> None:
    """`true` allows everything, and `false` nothing."""
    inner = {"interface": {"inputs": {"x": {"type": "string"}}}, "effects": [when("state.input.x == 'a'", PAY)]}
    (tmp_path / "ship.yml").write_text(yaml.safe_dump(inner))
    ship = {"type": "use", "name": "ship", "path": "ship.yml", "inputs": {"x": {"from": "prime.b.value.k"}}}
    field = answers({"type": "object", "properties": {"k": inside}, "required": ["k"]})
    items = answers({"type": "array", "items": inside})
    for steps in (
        [field, passes("said", "prime.b.value.k"), when("state.prime.said.value == 'a'", PAY)],
        [field, made("said", f"{VALUE}.k"), when("state.prime.said.value == 'a'", PAY)],
        [field, ship],
        [items, each("prime.b.value", when("state.item == 'a'", PAY))],
    ):
        is_said(UNDECIDED if inside is False else BROKEN, steps, NEVER, folder=tmp_path)


def test_a_loop_over_a_list_that_has_limits() -> None:
    always = {"step": "pay", "always_after": "log"}
    first_three = {"in": "prime.b.value", "as": "item", "truncate": True}
    each_of_them = loop(step("pay", **ON), each=first_three, on_error="continue", max_iterations=3)
    is_said(HOLDS, [answers(LIST, "array"), LOG, each_of_them], always)
    assert way([answers({"type": "array"}, "array"), LOG, each_of_them], always)[-2:] == [
        "loop has no pass", "the end pay never ran after log",
    ]  # fmt: skip


def test_a_text_is_there_after_a_step_that_has_gone_well() -> None:
    number = {"type": "prompt", "name": "b", "prompt_type": "number", "template": "?"}
    for asks in (step("b"), passes("b", "input.x"), number):
        is_said(HOLDS, [asks, when(f"{VALUE} == null", PAY)], NEVER)
    # A model can say nothing at all.
    is_said(BROKEN, [number | {"prompt_type": "text"}, when(f"{VALUE} == null", PAY)], NEVER)


def test_a_text_has_what_every_text_has() -> None:
    always = {"step": "pay", "always": True}
    expr = "state.input.branch.startsWith('release/')"
    steps = [when(expr, step("x", **ON)), PAY]
    text, anything = ({"inputs": {"branch": one}} for one in ({"type": "string"}, {}))
    assert say(steps, always, interface=text).result != BROKEN
    assert way(steps, always, interface=anything)[-2:] == ["if the condition fails", "the end pay never ran"]


# -- how a step went [REDACTED]


def program(**keys: Any) -> dict[str, Any]:
    params = keys.pop("params", {})
    made_so = step("b", **keys)
    return made_so | {"params": {**made_so["params"], **params}}


MODEL = {"type": "prompt", "name": "b", "template": "?", **ON}


@pytest.mark.parametrize(
    ("result", "runs", "expr", "rule"),
    [
        (HOLDS, program(**ON), f"{ERROR} == null", {**AFTER, "only_after": "b"}),
        (HOLDS, program(**ON), f"!has({ERROR})", {**AFTER, "only_after": "b"}),
        (HOLDS, MODEL, f"{ERROR} == null", {**AFTER, "only_after": "b"}),
        (HOLDS, program(**ON), f"{CODE} == 0", {**AFTER, "only_after": "b"}),
        (HOLDS, program(**ON), f"!({ERROR} != null || {CODE} != 0)", {**AFTER, "only_after": "b"}),
        (BROKEN, program(**ON), f"{ERROR} != null", {**AFTER, "only_after": "b"}),
        (BROKEN, program(**ON), f"{CODE} != 0", {**AFTER, "only_after": "b"}),
        # Without `on_error`, the run ends with the failure.
        (HOLDS, program(), f"{ERROR} != null", NEVER),
        (HOLDS, program(), f"{CODE} != 0", NEVER),
        (BROKEN, program(params={"allow_nonzero": True}), f"{CODE} != 0", NEVER),
        (HOLDS, program(params={"allow_nonzero": True}, **ON), f"{CODE} == 0", {**AFTER, "only_after": "b"}),
        # What it has printed can be wrong all the same.
        (BROKEN, program(expect="value == 'ok'", **ON), f"{CODE} == 0", {**AFTER, "only_after": "b"}),
        (BROKEN, program(params={"parse": "json"}, **ON), f"{CODE} == 0", {**AFTER, "only_after": "b"}),
        # Nobody knows that before.
        (UNDECIDED, program(**ON), "state.prime.b.meta.cost_usd > 1", NEVER),
        (UNDECIDED, program(**ON), f"{ERROR} == 'a text'", NEVER),
    ],
)
def test_a_condition_can_ask_how_a_step_went(result: str, runs: Any, expr: str, rule: dict[str, Any]) -> None:
    is_said(result, [runs, when(expr, PAY)], rule)


def test_how_a_step_went_is_the_same_for_each_question() -> None:
    went_well = f"{CODE} == 0"
    steps = [program(**ON), when(went_well, step("approve")), when(went_well, PAY)]
    is_said(HOLDS, steps, AFTER)
    # Each pass has its own.
    repairs = loop(
        program(**ON), when(f"{CODE} != 0", step("repair")), min_iterations=1, max_iterations=3,
        **{"while": {"mode": "cel", "expr": f"{CODE} != 0"}},
    )  # fmt: skip
    is_said(HOLDS, [repairs], {"step": "repair", "at_most": 3})
    is_said(HOLDS, [repairs, when(f"{ERROR} == null", PAY)], {**AFTER, "only_after": "b"})


def test_the_way_says_how_a_program_has_ended_where_that_isn_t_clear() -> None:
    allowed = program(params={"allow_nonzero": True})
    assert way([allowed, when(f"{CODE} == 3", PAY)], NEVER)[0] == "b ends, with meta.exit_code 3"
    expected = program(expect="value == 'ok'", **ON)
    found = way([expected, when(f"{CODE} == 0", PAY)], {**AFTER, "only_after": "b"})
    assert found[0] == "b fails, with meta.exit_code 0"


def test_a_step_that_is_switched_off_has_neither() -> None:
    off = {"overrides": {"b": {"enabled": False}}}
    is_said(HOLDS, [program(), when(f"{ERROR} != null", PAY)], NEVER, **off)
    is_said(BROKEN, [program(), when(f"{ERROR} == null", PAY)], NEVER, **off)


# -- where a run comes to [REDACTED]


WANT = ask("want", "yes", "no", **ON)
AFTER_LOG = {"step": "pay", "only_after": "log"}
SOME = {"enum": ["a", 5]}
TOO_LONG = each("prime.b.value", step("x"), max_iterations=3)


def test_a_failure_behind_a_condition_takes_that_condition() -> None:
    prepares = group("a", when("state.prime.want.value == 'yes'", step("prepare")), LOG, **ON)
    is_said(HOLDS, [WANT, prepares, when("state.prime.want.value == 'no'", PAY)], AFTER_LOG)
    assert way([WANT, prepares, PAY], AFTER_LOG) == [
        "want somebody answers: yes", "a the condition is true", "a.prepare fails",
        "pay runs, and log hasn't ended before",
    ]  # fmt: skip


def test_a_failure_in_a_loop_takes_a_pass() -> None:
    orders = parsed("b", **ON)
    prepares = group("a", each("prime.b.value", step("prepare")), LOG, **ON)
    is_said(HOLDS, [orders, prepares, when(f"size({VALUE}) == 0", PAY)], AFTER_LOG)
    is_said(BROKEN, [orders, prepares, PAY], AFTER_LOG)


def test_where_a_list_is_missing_there_is_no_pass() -> None:
    """The one that gets them goes on after a failure, and each of them is paid."""
    steps = [parsed("b", **ON), each("prime.b.value", PAY)]
    is_said(HOLDS, steps, {**AFTER, "only_after": "b"})
    is_said(BROKEN, steps, NEVER)


@pytest.mark.parametrize(
    ("result", "steps"),
    [
        pytest.param(HOLDS, [ask("b", "yes", "no", expect="value == 'perhaps'")], id="no answer is expected"),
        pytest.param(HOLDS, [step("b", expect="value == 'x' && value == 'y'")], id="no value is"),
        pytest.param(
            HOLDS, [answers({"type": "array"}, "array"), TOO_LONG, when(f"size({VALUE}) <= 3", step("end", expect="1 == 2"))],
            id="too long a list ends the run",
        ),
        pytest.param(
            BROKEN, [answers({"type": "array"}, "array"), TOO_LONG, when(f"size({VALUE}) > 3", step("end", expect="1 == 2"))],
            id="a short one doesn't",
        ),
        pytest.param(
            HOLDS, [answers(SOME), when(f"{VALUE} > 3", step("x")), when(f"{VALUE} != 'a'", step("end", expect="1 == 2"))],
            id="a question that fails for a text",
        ),
        pytest.param(
            HOLDS, [answers(SOME), made("n", f"{VALUE} > 3"), when(f"{VALUE} != 'a'", step("end", expect="1 == 2"))],
            id="a step that fails for it",
        ),
    ],
)  # fmt: skip
def test_what_ends_the_run_lets_nothing_through(result: str, steps: list[Any]) -> None:
    """In front of `pay`: does a run come there?"""
    is_said(result, [*steps, PAY], NEVER)


def test_what_is_expected_of_a_value_counts_where_it_is_passed_on() -> None:
    pinned = step("b", expect="value == 'a'")
    said = passes("said", "prime.b.value")
    is_said(UNDECIDED, [pinned, said, when("state.prime.said.value == 'z'", PAY)], NEVER)
    is_said(BROKEN, [step("b"), said, when("state.prime.said.value == 'z'", PAY)], NEVER)
    # A text is no list.
    is_said(HOLDS, [parsed("b", expect="value == 'a'"), each("prime.b.value", PAY)], NEVER)
    asks = ask("b", "yes", "no", expect="value == 'yes'")
    rule = {"step": "pay", "only_after": "said", "when": "value != 'no'"}
    is_said(UNDECIDED, [asks, made("said", "state.prime.b.value"), PAY], rule)


def test_two_loops_over_one_list_find_the_same_in_it() -> None:
    inner = each("input.all", when("state.item == 'b' && state.outer == 'a'", PAY))
    outer = loop(inner, each={"in": "input.all", "as": "outer"})
    assert say([outer], NEVER).result == UNDECIDED
    once = each("input.all", when("state.item == 'b'", PAY))
    assert say([once], NEVER).result == BROKEN
    # And so does the same one in the next pass of another.
    later = loop(
        each("input.all", when("state.item == 'b'", PAY), when("state.item == 'a'", step("x"))),
        each={"in": "input.twice", "as": "n"},
    )  # fmt: skip
    assert say([later], {"step": "pay", "at_most": 1}).result == BROKEN


def test_a_list_can_have_more_things_than_the_one_that_is_shown() -> None:
    steps = [parsed("b"), when(f"size({VALUE}) > 0", each("prime.b.value", PAY))]
    assert way(steps, {"step": "pay", "at_most": 1}) == [
        "b gives a list with 2 things or more in it", "if the condition is true", "loop a pass begins",
        "pay runs", "loop another pass", "pay runs for the second time",
    ]  # fmt: skip
