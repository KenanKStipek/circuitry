"""What the proof says of the rules of a document (#1318), in the words that people see."""

from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest
import yaml

from circuitry.core.compiler import apply_effect_overrides, compile_orchestration
from circuitry.core.rules_outline import document_outline
from circuitry.rules.outline import UNKNOWN, If
from circuitry.rules.proof import BROKEN, HOLDS, UNDECIDED, prove

MODEL = "{mode: model, template: Leave?}"


def step(name: str, **keys: Any) -> dict[str, Any]:
    params = {"command": name, "allowed_commands": [name]}
    return {"type": "tool", "name": name, "provider": "shell", "params": params, **keys}


def group(name: str | None, *steps: Any, **keys: Any) -> dict[str, Any]:
    named = {} if name is None else {"name": name}
    return {"type": "dynamic", **named, "effects": list(steps), **keys}


def ask(name: str, *options: Any, **keys: Any) -> dict[str, Any]:
    params = {"question": "Well?", "options": list(options)}
    return {"type": "tool", "name": name, "provider": "ask", "params": params, **keys}


def when(expr: str | None, *then: Any, **keys: Any) -> dict[str, Any]:
    asks = {"mode": "model", "template": "Yes?"} if expr is None else {"mode": "cel", "expr": expr}
    return {"type": "if", "if": asks, "then": list(then), **keys}


def loop(*body: Any, **keys: Any) -> dict[str, Any]:
    return {"type": "loop", "body": list(body), **keys}


def tree(name: str, *steps: Any, **keys: Any) -> dict[str, Any]:
    return group(name, *steps, flow="tree", **keys)


def say(
    effects: list[Any],
    rule: dict[str, Any],
    *,
    folder: Path | None = None,
    overrides: dict[str, Any] | None = None,
    runtime: dict[str, Any] | None = None,
    **keys: Any,
) -> Any:
    orch = {"effects": effects, "rules": [rule], **keys}
    root = compile_orchestration(
        orch=orch, document_dir=folder, confinement_root=folder, trusted=True
    )
    if overrides:
        root, _ = apply_effect_overrides(root, overrides, profile_name="p")
    path = folder / "doc.yml" if folder is not None else None
    outline, rules = document_outline(
        root, orch["rules"], root_path=path, interface=orch.get("interface"), runtime=runtime
    )
    return prove(outline, rules)[0]


def way(*args: Any, **keys: Any) -> list[str]:
    found = say(*args, **keys)
    assert found.result == BROKEN, found
    return [" ".join(line) for line in found.way]


def holds(*args: Any, **keys: Any) -> str:
    """ "always", or "unless stopped"."""
    found = say(*args, **keys)
    assert found.result == HOLDS, found
    return "unless stopped" if found.unless_stopped else "always"


AFTER = {"step": "pay", "only_after": "approve"}
AFTER_YES = {**AFTER, "when": "value == 'yes'"}
IS_YES = "state.prime.approve.value == 'yes'"


def test_a_step_that_a_model_s_yes_leads_to() -> None:
    steps = [when(None, step("pay"), name="leaving", **{"else": [step("approve")]})]
    assert way(steps, AFTER) == [
        "leaving the model says yes",
        "leaving.pay runs, and approve hasn't ended before",
    ]


def test_an_answer_is_followed_into_the_question_about_it() -> None:
    steps = [ask("approve", "yes", "no"), when(IS_YES, step("pay"))]
    assert holds(steps, AFTER_YES) == "always"
    assert way([steps[0], step("pay")], AFTER_YES) == [
        "approve somebody answers: no",
        "pay runs, and the last result of approve wasn't so",
    ]
    other = when("state.prime.approve.value != 'no'", step("pay"))
    assert holds([ask("approve", "yes", "no"), other], AFTER_YES) == "always"
    # Here, somebody can say something else.
    asks = ask("approve", "yes", "no")
    asks["params"]["other"] = True
    assert way([asks, other], AFTER_YES)[0] == 'approve gives "another text"'


PROMPT = {"type": "prompt", "name": "notify", "template": "Write."}


def test_the_settings_say_how_often_a_prompt_is_tried() -> None:
    once = {"step": "notify", "at_most": 1}
    assert holds([PROMPT], once) == "always"
    assert holds([PROMPT], once, runtime={"default_prompt_retries": 1}) == "always"
    for tries in (2, "2", 2.9):
        runtime = {"default_prompt_retries": tries}
        assert way([PROMPT], once, runtime=runtime)[-1] == (
            "notify runs for the second time"
        )
        assert holds([PROMPT], {**once, "at_most": 2}, runtime=runtime) == "always"
        own = {**PROMPT, "retries": {"max_attempts": 1}}
        assert holds([own], once, runtime=runtime) == "always"


def test_with_no_try_at_all_a_prompt_gives_null() -> None:
    runtime = {"default_prompt_retries": 0}
    asks = when("state.prime.notify.value", step("pay"), **{"else": [step("other")]})
    steps = [{**PROMPT, "prompt_type": "boolean"}, asks]
    assert holds(steps, {"step": "pay", "at_most": 0}, runtime=runtime) == "always"
    rule = {"step": "other", "only_after": "notify", "when": "value == false"}
    assert holds(steps, rule) == "always"
    assert say(steps, rule, runtime=runtime).result == BROKEN


@pytest.mark.parametrize("tries", ["two", None, [2], float("inf")])
def test_a_setting_that_is_no_number_ends_the_run(tries: Any) -> None:
    """Whatever the `on_error` of the prompt says."""
    steps = [{**PROMPT, "on_error": "skip"}, step("pay")]
    rule = {"step": "pay", "always": True}
    assert holds(steps, rule) == "unless stopped"
    assert way(steps, rule, runtime={"default_prompt_retries": tries}) == [
        "notify fails",
        "the end pay never ran",
    ]


def test_a_field_of_an_answer_is_followed() -> None:
    rule = {**AFTER, "when": "value.what == 'yes'"}
    approve = step("approve")
    approve["params"]["parse"] = "json"
    asks = when("state.prime.approve.value.what == 'yes'", step("pay"))
    assert holds([approve, asks], rule) == "always"
    rest = when("state.prime.approve.value.what != 'no'", step("pay"))
    assert way([approve, rest], rule)[-1] == "pay runs, and the last result of approve wasn't so"


def parsed(name: str, **keys: Any) -> dict[str, Any]:
    """A step that can give any JSON value."""
    return step(name, **keys) | {"params": {"command": name, "parse": "json"}}


def test_null_is_a_value_for_expect_and_when_and_nothing_for_an_if() -> None:
    # The step can meet this, with null, which an `if` reads as not there.
    steps = [parsed("b", expect="value == null && value != false"), step("c")]
    assert way(steps, {"step": "c", "only_after": "b", "when": "value == 'x'"}) == [
        "b gives null",
        "c runs, and the last result of b wasn't so",
    ]
    rule = {"step": "c", "only_after": "b", "when": "value != false"}
    asks = when("state.prime.b.value != false", step("c"))
    assert holds([parsed("b"), asks], rule) == "always"
    other = when("!(state.prime.b.value == false)", step("c"))
    assert holds([parsed("b"), other], rule) == "always"
    # Null and false both go into the `else` here, and only null meets the rule.
    asks = when("state.prime.b.value != false", step("x"), **{"else": [step("c")]})
    assert way([parsed("b"), asks], rule)[-1] == "c runs, and the last result of b wasn't so"


def test_a_field_with_null_is_another_one_than_none_for_expect() -> None:
    # `{}` has no k, which fails; `{"k": null}` meets it. An `if` can't tell them apart.
    rule = {"step": "c", "only_after": "b", "when": "value.k != null"}
    steps = [
        parsed("b", expect="value.k != 'a'"),
        when("state.prime.b.value.k != 'a'", step("x"), **{"else": [step("c")]}),
    ]
    assert way(steps, rule)[-1] == "c runs, and the last result of b wasn't so"
    steps = [parsed("b", expect="value.k != 'a' && value.k != null"), step("c")]
    assert holds(steps, rule) == "always"


def test_a_number_that_cel_can_t_have_ends_a_run() -> None:
    always = {"step": "reply", "always": True}
    asks = when("state.prime.check.value == 'ok' || true", step("x", on_error="skip"))
    assert way([parsed("check", on_error="skip"), asks, step("reply")], always) == [
        "check gives a number that is too large for a condition",
        "if the condition fails",
        "the end reply never ran",
    ]
    # What a program prints is a text, and so is an input that says so.
    assert holds([step("check", on_error="skip"), asks, step("reply")], always)
    asks = when("state.prime.check.value == 1", step("x", on_error="skip"))
    assert holds([ask("check", 1, 2, on_error="skip"), asks, step("reply")], always)
    sure = {"type": "prompt", "name": "check", "template": "?", "prompt_type": "boolean"}
    assert holds([sure | {"on_error": "skip"}, asks, step("reply")], always)
    asks = when("state.input.mode == 'fast'", step("x", on_error="skip"))
    assert way([asks, step("reply")], always)[:2] == [
        "input.mode is a number that is too large for a condition", "if the condition fails",
    ]  # fmt: skip
    for kind, result in (("string", HOLDS), ("number", BROKEN)):
        root = compile_orchestration(orch={"effects": [asks, step("reply")]}, trusted=True)
        outline, rules = document_outline(
            root, [always], root_path=None, interface={"inputs": {"mode": {"type": kind}}}
        )
        assert prove(outline, rules)[0].result == result


def test_it_is_the_last_result_that_counts() -> None:
    body = [ask("approve", "yes", "no"), when("state.prime.approve.value == 'no'", step("other"))]
    steps = [loop(*body, max_iterations=3, **{"while": {"mode": "model", "template": "?"}}), step("pay")]
    assert way(steps, AFTER_YES)[-1] == "pay runs, and approve hasn't ended before"
    steps = [ask("approve", "yes", "no"), step("other"), step("pay")]
    steps[1]["name"] = "approve2"
    assert way([step("approve"), step("approve", on_error="skip") | {"name": "again"}, step("pay")],
               {"step": "pay", "only_after": "again"})[-1] == "pay runs, and again has failed"  # fmt: skip


def test_a_step_that_failed_allows_nothing() -> None:
    steps = [step("approve", on_error="continue"), step("pay")]
    assert way(steps, AFTER) == ["approve fails", "pay runs, and approve has failed"]
    assert holds([step("approve"), step("pay")], AFTER) == "always"


def test_each_attempt_counts() -> None:
    again = {"retries": {"max_attempts": 2}}
    assert way([step("pay", **again)], {"step": "pay", "at_most": 1}) == [
        "pay fails",
        "pay runs for the second time",
    ]
    assert holds([step("pay", **again)], {"step": "pay", "at_most": 2}) == "always"
    # A question is asked once, whatever happens.
    assert holds([ask("pay", "a")], {"step": "pay", "at_most": 1}) == "always"


def test_an_expectation_can_fail_a_step_that_has_done_its_work() -> None:
    pay = step("pay", expect="value == 'ok'", retries={"max_attempts": 2})
    assert way([pay], {"step": "pay", "at_most": 1})[-1] == "pay runs for the second time"


@pytest.mark.parametrize(
    ("keys", "most"),
    [
        ({"each": {"in": "input.x", "as": "x"}, "max_iterations": 3}, 3),
        ({"while": {"mode": "model", "template": "?"}, "max_iterations": 2}, 2),
        ({"each": {"in": "input.x", "as": "x"}, "max_iterations": 2, "flow": "tree"}, 2),
        ({"each": {"in": "input.x", "as": "x"}, "max_iterations": 40}, 40),
    ],
)
def test_the_passes_of_a_loop_are_counted(keys: dict[str, Any], most: int) -> None:
    steps = [loop(step("pay"), **keys)]
    assert holds(steps, {"step": "pay", "at_most": most}) == "always"
    assert say(steps, {"step": "pay", "at_most": most - 1}).result == BROKEN


def test_a_loop_without_a_limit_ends_for_the_proof() -> None:
    steps = [loop(step("pay"), each={"in": "input.x", "as": "x"})]
    assert way(steps, {"step": "pay", "at_most": 1})[-1] == "pay runs for the second time"


def test_the_passes_of_a_while_never_run_at_the_same_time() -> None:
    """`flow: tree` is for the passes of an `each`. The question comes before each pass."""
    asks = {"mode": "model", "template": "More?"}
    takes = loop(step("lock", on_error="skip"), name="takes", flow="tree", **{"while": asks})
    rule = {"step": "unlock", "always_after": "lock"}
    assert way([takes, step("unlock")], rule) == [
        "takes a pass begins", "takes.lock runs", "takes the question fails",
        "the end unlock never ran after lock",
    ]  # fmt: skip
    # Each one sees what the one before it has written.
    ends = {"mode": "cel", "expr": "state.iter.index < 0 || state.prime.takes.last.lock.value == 'more'"}
    once = {"step": "other", "only_after": "lock", "when": "value != 'more'"}
    takes = loop(step("lock"), name="takes", flow="tree", **{"while": ends})
    assert holds([takes, step("other")], {"step": "other", "only_after": "takes"}) == "always"
    assert say([takes, step("other")], once).result == UNDECIDED


def test_a_list_that_is_written_out_is_counted(tmp_path: Path) -> None:
    child = {
        "interface": {"inputs": {"who": {"type": "array"}}},
        "effects": [loop(step("pay"), each={"in": "input.who", "as": "x"})],
    }
    (tmp_path / "child.yml").write_text(yaml.safe_dump(child))
    steps = [{"type": "use", "name": "all", "path": "child.yml", "inputs": {"who": ["a", "b"]}}]
    assert holds(steps, {"step": "pay", "at_most": 2}, folder=tmp_path) == "always"
    assert way(steps, {"step": "pay", "at_most": 1}, folder=tmp_path)[-1] == (
        "all.pay runs for the second time"
    )


def test_what_runs_at_the_end_runs_always() -> None:
    always = {"step": "reply", "always": True}
    assert way([step("work"), step("reply")], always) == ["work fails", "the end reply never ran"]
    assert holds([step("work")], always, **{"finally": [step("reply")]}) == "unless stopped"
    assert way([step("work")], always, **{"finally": [step("log"), step("reply")]}) == [
        "log fails",
        "the end reply never ran",
    ]


def test_what_takes_over_a_failure() -> None:
    always = {"step": "reply", "always": True}
    for how in ("skip", "continue"):
        assert holds([step("work", on_error=how), step("reply")], always) == "unless stopped"
        assert holds([group("g", step("work"), on_error=how), step("reply")], always)
        # An `if` only does so for its question.
        asks = when(None, step("work"), on_error=how)
        assert way([asks, step("reply")], always) == ["work fails", "the end reply never ran"] or (
            way([asks, step("reply")], always)[-1] == "the end reply never ran"
        )
    body = loop(step("work"), each={"in": "input.x", "as": "x"}, max_iterations=2)
    assert holds([{**body, "on_error": "break"}, step("reply")], always)
    assert way([body, step("reply")], always)[-1] == "the end reply never ran"


def test_a_lock_is_released_after_it_was_taken() -> None:
    rule = {"step": "unlock", "always_after": "lock"}
    assert way([step("lock"), step("work"), step("unlock")], rule) == [
        "lock fails",
        "the end unlock never ran after lock",
    ]
    inside = group("all", step("lock"), step("work"), **{"finally": [step("unlock")]})
    assert holds([inside], rule) == "always"
    after = [step("lock", on_error="skip"), step("unlock")]
    assert holds(after, rule) == "unless stopped"


def test_branches_run_at_the_same_time() -> None:
    both = [step("approve"), step("pay")]
    assert way([tree("both", *both)], AFTER) == [
        "both.pay runs, and approve hasn't ended before",
    ]
    # One after the other, in their order.
    assert holds([tree("both", *both, max_concurrency=1, stop_on_error=True)], AFTER) == "always"
    assert way([tree("both", *both, max_concurrency=1)], AFTER) == [
        "both.approve fails",
        "both.pay runs, and approve has failed",
    ]


def test_a_branch_is_left_out_after_a_failure() -> None:
    always = {"step": "reply", "always": True}
    branches = [step("work"), step("reply")]
    found = way([tree("both", *branches, stop_on_error=True)], always)
    assert found == [
        "both.work fails",
        "both.reply is left out, because another branch has failed",
        "the end reply never ran",
    ]
    assert holds([tree("both", *branches)], always) == "unless stopped"


def test_a_step_that_is_switched_off_doesn_t_run() -> None:
    rule = {"step": "reply", "always": True}
    off = {"reply": {"enabled": False}}
    assert holds([step("reply")], rule) == "unless stopped"
    assert way([step("reply")], rule, overrides=off) == ["the end reply never ran"]
    allowed = {"approve": {"enabled": False}}
    assert way([step("approve"), step("pay")], AFTER, overrides=allowed)


def test_a_name_stands_for_every_step_of_it_and_a_path_for_one(tmp_path: Path) -> None:
    (tmp_path / "child.yml").write_text(yaml.safe_dump({"effects": [step("pay")]}))
    steps = [
        {"type": "use", "name": "early", "path": "child.yml", "on_error": "skip"},
        step("approve"),
        step("pay"),
    ]
    assert way(steps, AFTER, folder=tmp_path)[-1] == (
        "early.pay runs, and approve hasn't ended before"
    )
    assert holds(steps, {**AFTER, "step": "approve.pay"}, folder=tmp_path)
    assert way(steps, {**AFTER, "step": "early.pay"}, folder=tmp_path)


def test_what_a_model_writes_can_have_a_step_of_that_name() -> None:
    plan = {"type": "reflector", "name": "plan", "prompt": "Write a plan."}
    found = say([plan, step("approve"), step("pay")], AFTER)
    assert found.result == UNDECIDED
    assert found.reason == "plan: a model writes its steps during the run"
    # Not one of that path.
    assert holds([plan, group("g", step("approve"), step("pay"))], {**AFTER, "step": "g.pay"})
    # A way without the plan breaks the rule all the same.
    assert say([plan, step("pay")], AFTER).result == BROKEN


def test_a_document_that_is_only_known_during_the_run() -> None:
    steps = [{"type": "use", "name": "more", "inline": "{{{input.text}}}"}, step("pay")]
    found = say(steps, {"step": "pay", "at_most": 1})
    assert (found.result, found.reason) == (
        UNDECIDED,
        "more: what it runs is only known during the run",
    )


def test_a_prompt_that_a_model_may_take_apart() -> None:
    steps = [{"type": "prompt", "name": "big", "template": "Do it."}, step("pay")]
    rule = {"step": "pay", "at_most": 1}
    runtime = {"complexity": {"decomposition": {"enabled": True}}}
    assert holds(steps, rule) == "always"
    assert say(steps, rule, runtime=runtime).result == UNDECIDED


def test_what_is_only_known_during_the_run_can_be_tried_again() -> None:
    """Also if the rule names it by its path, so that no step in it can be meant."""
    why = "a model can take it apart into steps of its own during the run"
    plans = {"complexity": {"decomposition": {"enabled": True}}}
    rule = {"step": "g.notify", "at_most": 1}
    for own, settings in (({"retries": {"max_attempts": 3}}, {}), ({}, {"default_prompt_retries": 3})):
        steps = [group("g", {**PROMPT, **own})]
        found = say(steps, rule, runtime={**plans, **settings})
        assert (found.result, found.reason) == (UNDECIDED, f"g.notify: {why}")
        assert say(steps, {**rule, "at_most": 2}, runtime={**plans, **settings}).result == UNDECIDED
        assert holds(steps, {**rule, "at_most": 3}, runtime={**plans, **settings}) == "always"
    assert holds([group("g", PROMPT)], rule, runtime=plans) == "always"

    uses = {"type": "use", "name": "more", "inline": "{{{input.text}}}"}
    rule = {"step": "g.more", "at_most": 1}
    assert holds([group("g", uses)], rule) == "always"
    uses["retries"] = {"max_attempts": 2}
    found = say([group("g", uses)], rule)
    assert found.result == UNDECIDED
    assert found.reason == "g.more: what it runs is only known during the run"
    assert holds([group("g", uses)], {**rule, "at_most": 2}) == "always"
    # In a loop, each pass has as many attempts.
    twice = loop(group("g", uses), name="l", max_iterations=2, **{"while": {"mode": "model", "template": "?"}})
    assert say([twice], {"step": "l.g.more", "at_most": 3}).result == UNDECIDED
    assert holds([twice], {"step": "l.g.more", "at_most": 4}) == "always"


def test_a_condition_that_can_t_be_followed_goes_both_ways() -> None:
    same = "state.prime.check.value == state.prime.other.value"
    checks = [step("check"), step("other")]
    found = say([*checks, when(same, step("approve")), when(same, step("pay"))], AFTER)
    # Nobody knows that it goes the same way twice.
    assert found.result == UNDECIDED
    assert found.reason == "nobody can say before a run whether this can happen"
    assert [" ".join(line) for line in found.way] == [
        "if the condition is false", "if the condition is true",
        "pay runs, and approve hasn't ended before",
    ]  # fmt: skip
    # Once, it can go as it likes.
    assert way([*checks, when(same, step("pay"))], AFTER)[0] == "if the condition is true"


def test_there_is_a_limit() -> None:
    steps = [
        tree(f"t{n}", *(group(f"g{m}", step("a"), step("pay")) for m in range(6))) for n in range(3)
    ]
    root = compile_orchestration(orch={"effects": steps}, trusted=True)
    outline, rules = document_outline(root, [{"step": "pay", "only_after": "a"}], root_path=None)
    found = prove(outline, rules, states=10)[0]
    assert found.result in (UNDECIDED, BROKEN)
    rule = [{"step": "pay", "always_after": "a"}]
    outline, rules = document_outline(root, rule, root_path=None)
    found = prove(outline, rules, states=10)[0]
    assert found.result == UNDECIDED
    assert found.reason.startswith("there are too many ways")


def test_many_branches_don_t_multiply_the_ways() -> None:
    branches = [group(f"g{n}", step(f"work{n}"), step("pay")) for n in range(40)]
    for keys in ({}, {"stop_on_error": True}, {"stop_on_error": True, "max_concurrency": 3}):
        steps = [step("approve"), tree("all", *branches, **keys), step("reply")]
        found = say(steps, AFTER)
        assert (found.result, found.unless_stopped) == (HOLDS, False)
        assert found.states < 2000
        found = say(steps, {"step": "reply", "always_after": "pay"})
        assert found.result == BROKEN and found.states < 2000


def test_many_passes_at_the_same_time_are_counted() -> None:
    each = {"each": {"in": "input.x", "as": "x"}, "flow": "tree"}
    steps = [loop(step("pay"), max_iterations=50, **each)]
    assert holds(steps, {"step": "pay", "at_most": 50}) == "always"
    assert say(steps, {"step": "pay", "at_most": 50}).states < 20_000
    found = way([loop(step("pay"), name="all", **each)], {"step": "pay", "at_most": 49})
    assert found == [
        "all 50 passes at the same time",
        "all.pay runs",
        "all.pay the same 48 more times",
        "all.pay runs for the 50th time",
    ]


def test_a_way_through_many_steps_has_a_few_lines() -> None:
    steps = [step(f"s{n}", on_error="skip") for n in range(200)]
    steps.insert(150, when(None, step("approve"), name="sure"))
    assert way([*steps, step("pay")], AFTER) == [
        "sure the model says no",
        "pay runs, and approve hasn't ended before",
    ]


def test_what_comes_again_and_again_is_there_once() -> None:
    often = {"step": "pay", "at_most": 9}
    each = {"each": {"in": "input.x", "as": "x"}}
    assert way([loop(step("pay"), name="all", **each)], often) == [
        "all a pass begins",
        "all.pay runs",
        "all the same 8 more times",
        "all another pass",
        "all.pay runs for the 10th time",
    ]
    again = step("pay", retries={"max_attempts": 30})
    assert way([again], {"step": "pay", "at_most": 21}) == [
        "pay fails",
        "pay runs for the second time, after a failure, and fails",
        "pay the same 19 more times",
        "pay runs for the 22nd time",
    ]
    each = {"each": {"in": "input.y", "as": "y"}}
    inner = loop(step("pay"), name="four", max_iterations=4, **each)
    each = {"each": {"in": "input.x", "as": "x"}}
    found = way([loop(inner, name="all", **each)], {"step": "pay", "at_most": 20})
    assert found[:6] == [
        "all a pass begins",
        "all.four a pass begins",
        "all.four.pay runs",
        "all.four the same 3 more times",
        "all.four is over",
        "all the same 4 more times",
    ]
    assert found[6:] == [
        "all another pass",
        "all.four a pass begins",
        "all.four.pay runs for the 21st time",
    ]
    # Twice is short enough to be read.
    assert len(way([loop(step("pay"), **each)], {"step": "pay", "at_most": 2})) == 6


def _checks(name: str, *fields: str) -> dict[str, Any]:
    """A prompt that answers with JSON, as its schema says."""
    kinds = {"passed": {"type": "boolean"}, "notes": {"type": "string"}}
    schema = {"type": "object", "required": list(fields), "properties": {f: kinds[f] for f in fields}}
    return {"type": "prompt", "name": name, "template": "?", "prompt_type": "json", "schema": schema}


def test_a_schema_says_what_a_model_can_answer() -> None:
    rule = {**AFTER, "when": "value.passed == true"}
    asks = when("state.prime.approve.value.passed", step("pay"))
    assert holds([_checks("approve", "passed", "notes"), asks], rule)
    asks["else"] = [step("pay")]
    assert way([_checks("approve", "passed", "notes"), asks], rule)[0] == (
        'approve gives {"passed": false, "notes": "a text"}'
    )
    # Without it, a model can also say 1, and an `if` takes that for true.
    found = [parsed("approve"), when("state.prime.approve.value.passed", step("pay"))]
    assert way(found, rule)[0] == 'approve gives {"passed": 1}'


def test_an_input_is_the_same_all_the_time() -> None:
    for asks in ("state.input.amount > 100", "state.input.amount", "state.input.amount.startsWith('a')"):
        steps = [when(asks, step("approve")), when(asks, step("pay"))]
        assert holds(steps, AFTER), asks
    steps = [when("state.input.amount > 100", step("approve")), when("state.input.amount > 50", step("pay"))]
    assert way(steps, AFTER)[:3] == [
        "input.amount is 75.0", "if the condition is false", "if the condition is true",
    ]  # fmt: skip
    # Also for branches that run at the same time, and in what a loop goes through.
    big = "state.order.total > 100"
    each = {"each": {"in": "input.orders", "as": "order"}}
    assert holds([loop(when(big, step("approve")), when(big, step("pay")), **each)], AFTER)
    one = {**each, "flow": "tree", "max_iterations": 1}
    assert holds([loop(when(big, step("approve")), when(big, step("pay")), **one)], AFTER)
    yes, no = when("state.input.ok == true", step("pay")), when("state.input.ok == false", step("pay"))
    assert holds([tree("t", yes, no)], {"step": "pay", "at_most": 1})
    # The next loop goes through the same orders, but nobody knows which of them is which.
    twice = [loop(when(big, step("approve")), **each), loop(when(big, step("pay")), **each)]
    assert say(twice, AFTER).result == UNDECIDED


def test_a_list_is_as_long_in_one_loop_as_in_the_next() -> None:
    each = {"each": {"in": "input.files", "as": "file"}}
    steps = [loop(step("approve"), name="a", **each), loop(step("pay"), name="b", **each)]
    assert holds(steps, AFTER) == "always"
    other = loop(step("approve"), name="a", each={"in": "input.others", "as": "file"})
    assert way([other, steps[1]], AFTER) == [
        "a has no pass", "b a pass begins", "b.pay runs, and approve hasn't ended before",
    ]  # fmt: skip
    # The same for a list that a step gives, or that is in what it gives.
    for path in ("prime.fetch.value", "prime.fetch.value.files"):
        each = {"each": {"in": path, "as": "file"}}
        steps = [loop(step("approve"), name="a", **each), loop(step("pay"), name="b", **each)]
        assert holds([parsed("fetch"), *steps], AFTER) == "always"
    # A step that runs again can give another one.
    each = {"each": {"in": "prime.fetch.value", "as": "file"}}
    one = when("size(state.prime.fetch.value) == 1", loop(step("pay"), name="b", **each))
    again = loop(parsed("fetch"), one, **{"while": {"mode": "model", "template": "More?"}})
    assert holds([parsed("fetch"), one], {"step": "pay", "at_most": 1}) == "always"
    assert way([again], {"step": "pay", "at_most": 1})[-1] == "b.pay runs for the second time"
    # And for one in what another loop goes through.
    each = {"each": {"in": "order.lines", "as": "line"}}
    steps = [loop(step("approve"), name="a", **each), loop(step("pay"), name="b", **each)]
    orders = {"each": {"in": "input.orders", "as": "order"}}
    first = {**AFTER, "step": "all.b.pay", "only_after": "all.a.approve"}
    assert holds([loop(*steps, name="all", **orders)], first) == "always"
    apart = [loop(steps[0], name="x", **orders), loop(steps[1], name="y", **orders)]
    assert say(apart, AFTER).result == UNDECIDED


@pytest.mark.parametrize("flow", ["chain", "tree"])
def test_a_loop_has_as_many_passes_as_a_condition_says_of_its_list(flow: str) -> None:
    each = {"each": {"in": "input.orders", "as": "order"}, "flow": flow}
    pays = loop(step("pay"), name="all", **each)
    orders = "state.input.orders"
    for some in (f"size({orders}) > 0", f"{orders} != []", f"!(size({orders}) == 0)"):
        assert holds([when(some, step("approve")), pays], AFTER) == "always"
        assert holds([when(some, **{"then": [], "else": [pays]})], {"step": "pay", "at_most": 0}) == "always"
    found = way([when(f"size({orders}) > 1", step("approve")), pays], AFTER)
    assert found[:2] == ["input.orders is a list with one thing in it", "if the condition is false"]
    assert found[-1] == "all.pay runs, and approve hasn't ended before"

    guarded = [when(f"size({orders}) <= 2", pays)]
    assert holds(guarded, {"step": "pay", "at_most": 2}) == "always"
    assert way(guarded, {"step": "pay", "at_most": 1})[0] == "input.orders is a list with 2 things in it"
    # A list that is too long ends the loop before its first pass.
    fails = loop(step("pay", on_error="skip"), name="all", max_iterations=3, **each)
    steps = [group("box", fails, on_error="skip"), step("done")]
    rule = {"step": "done", "only_after": "all"}
    assert holds([when(f"size({orders}) <= 3", *steps)], rule) == "always"
    found = way([when(f"size({orders}) <= 4", *steps)], rule)
    assert found[0] == "input.orders is a list with 4 things in it"
    assert found[2] == "box.all its list is longer than max_iterations"


def test_a_list_that_is_known_says_what_is_in_it() -> None:
    each = {"each": {"in": "input.orders", "as": "order"}}
    pays = loop(when("state.order > 5", step("pay")), **each)
    rule = {"step": "pay", "at_most": 0}
    assert say([when("state.input.orders != []", pays)], rule).result == BROKEN
    # Nobody has looked whether there is such an order in that one.
    assert say([when("state.input.orders == [1, 2]", pays)], rule).result == UNDECIDED


def test_what_isn_t_a_list_has_no_pass() -> None:
    each = {"each": {"in": "prime.fetch.value", "as": "file"}}
    steps = [parsed("fetch"), loop(step("approve"), name="a", **each)]
    asks = when("state.prime.fetch.value == 'none'", step("pay"))
    assert way([*steps, asks], AFTER)[-1] == "pay runs, and approve hasn't ended before"
    not_one = when("state.prime.fetch.value == 'none'", loop(step("pay"), name="b", **each))
    assert holds([parsed("fetch"), not_one], {"step": "pay", "at_most": 0}) == "always"


def test_a_used_document_gets_the_list_of_the_one_around_it(tmp_path: Path) -> None:
    child = {
        "interface": {"inputs": {"files": {"type": "array"}}},
        "effects": [loop(step("pay"), name="b", each={"in": "input.files", "as": "file"})],
    }
    (tmp_path / "child.yml").write_text(yaml.safe_dump(child))
    approve = loop(step("approve"), name="a", each={"in": "input.files", "as": "file"})
    uses = {"type": "use", "name": "u", "path": "child.yml", "inputs": {"files": {"from": "input.files"}}}
    # That they are the same isn't followed, and so nothing is called broken.
    assert say([approve, uses], AFTER, folder=tmp_path).result == UNDECIDED
    assert say([uses], {"step": "pay", "at_most": 1}, folder=tmp_path).result == BROKEN


def test_a_used_document_has_the_lists_of_its_defaults(tmp_path: Path) -> None:
    rule = {"step": "pay", "at_most": 2}

    def child(inputs: dict[str, Any], path: str = "input.who", **keys: Any) -> None:
        pays = loop(step("pay"), name="all", each={"in": path, "as": "one"}, **keys)
        made = {"interface": {"inputs": inputs}, "effects": [pays]}
        (tmp_path / "child.yml").write_text(yaml.safe_dump(made))

    uses: dict[str, Any] = {"type": "use", "name": "u", "path": "child.yml"}
    lists = {"who": {"type": "array", "default": ["a", "b"]}}
    for keys in ({}, {"flow": "tree"}, {"max_iterations": 2}):
        child(lists, **keys)
        assert holds([uses], rule, folder=tmp_path) == "always"
        assert way([uses], {**rule, "at_most": 1}, folder=tmp_path)[-1].endswith("for the second time")
    # What the step gives goes before, also as the text of a list.
    child(lists)
    for who in (["a", "b", "c"], '["a", "b", "c"]'):
        steps = [{**uses, "inputs": {"who": who}}]
        assert holds(steps, {**rule, "at_most": 3}, folder=tmp_path) == "always"
        assert say(steps, rule, folder=tmp_path).result == BROKEN
    assert say([{**uses, "inputs": {"who": {"from": "input.who"}}}], rule, folder=tmp_path).result == BROKEN
    # A list in one of them, and what is none: that has no pass.
    child({"order": {"type": "object", "default": {"lines": [1, 2]}}}, "input.order.lines")
    assert holds([uses], rule, folder=tmp_path) == "always"
    child({"order": {"type": "object", "default": {"lines": "none"}}}, "input.order.lines")
    assert holds([uses], {**rule, "at_most": 0}, folder=tmp_path) == "always"


COLLECTS = {"name": "a", "collect": "approve", "each": {"in": "input.files", "as": "file"}}
REVIEW = {"effects": [ask("approve", "yes", "no")]}


@pytest.mark.parametrize(
    ("steps", "rule"),
    [
        pytest.param(
            [
                {"type": "use", "name": "review", "inline": yaml.safe_dump(REVIEW)},
                when("state.prime.review.approve.value == 'yes'", step("pay")),
            ],
            AFTER_YES, id="what is in a used document",
        ),
        pytest.param(
            [
                when(None, step("approve"), name="route"),
                when("state.prime.route.value.branch == 'then'", step("pay")),
            ],
            AFTER, id="what an if has chosen",
        ),
        *(
            pytest.param(
                [
                    loop(step("approve"), **COLLECTS),
                    loop(step("pay"), name="b", flow=flow, each={"in": "prime.a.collected.value", "as": "it"}),
                ],
                AFTER, id=f"what a loop has collected, {flow}",
            )
            for flow in ("chain", "tree")
        ),
        pytest.param(
            [
                loop(
                    when("state.iter.index > 0", step("repair")), step("test"),
                    name="fix", max_iterations=3, **{"while": {"mode": "model", "template": "More?"}},
                ),
            ],
            {"step": "repair", "only_after": "test"}, id="which pass it is",
        ),
        pytest.param(
            [
                loop(
                    when("state.prime.fix.prev.test.value == 'bad'", step("repair")), step("test"),
                    name="fix", max_iterations=3, **{"while": {"mode": "model", "template": "More?"}},
                ),
            ],
            {"step": "repair", "only_after": "test"}, id="the pass before",
        ),
        pytest.param(
            [
                loop(step("approve"), **COLLECTS),
                when("state.prime.a.value.termination.reason == 'max_iterations'", step("pay")),
            ],
            AFTER, id="how a loop has ended",
        ),
        pytest.param(
            [
                loop(step("approve"), **COLLECTS),
                loop(
                    when("state.it == 'ok'", step("pay")), name="b",
                    each={"in": "prime.a.collected.value", "as": "it"},
                ),
            ],
            AFTER, id="what is in what a loop has collected",
        ),
    ],
)  # fmt: skip
def test_what_the_run_decides_itself_and_nobody_follows_breaks_nothing(
    steps: list[Any], rule: dict[str, Any]
) -> None:
    """No run breaks these rules. So they aren't called broken, and the document runs."""
    found = say(steps, rule)
    assert (found.result, found.reason) == (
        UNDECIDED, "nobody can say before a run whether this can happen",
    )  # fmt: skip
    assert found.way[-1].step.endswith(("pay", "repair"))
    # One that a run can break before it comes to such a question is broken.
    assert say([step(rule["step"]), *steps], rule).result == BROKEN


@pytest.mark.parametrize("flow", ["chain", "tree"])
def test_a_longer_way_that_needs_no_such_answer_still_breaks_a_rule(flow: str) -> None:
    collected = loop(
        step("pay"), name="b", flow=flow, each={"in": "prime.a.collected.value", "as": "it"}
    )
    asks = ask("sure", "yes", "no")
    other = [asks, when("state.prime.sure.value == 'yes'", when(None, step("pay"), name="other"))]
    steps = [loop(step("approve"), **COLLECTS), when(None, collected, name="way", **{"else": other})]
    assert way(steps, AFTER)[-2:] == [
        "way.other the model says yes", "way.other.pay runs, and approve hasn't ended before",
    ]  # fmt: skip


def test_what_a_used_document_gives_back_is_followed() -> None:
    gives = {"interface": {"outputs": {"answer": {"path": "prime.approve.value"}}}, **REVIEW}
    steps = [
        {"type": "use", "name": "review", "inline": yaml.safe_dump(gives)},
        when("state.prime.review.value.answer == 'yes'", step("pay")),
    ]
    rule = {"step": "pay", "only_after": "review", "when": "value.answer == 'yes'"}
    assert holds(steps, rule) == "always"


def test_an_option_that_no_condition_names_is_possible_too() -> None:
    """Also where nobody knows any more what the last answer was."""
    steps = [ask("which", "a"), when("state.prime.which.value != 'b'", step("pay"))]
    root = compile_orchestration(orch={"effects": steps})
    outline, _ = document_outline(root, [], root_path=None)
    asks = outline.steps[1]
    assert isinstance(asks, If)
    assert asks.condition.outcomes((UNKNOWN,)) >= {"yes", "no"}


def test_what_a_step_passes_on_isn_t_something_new() -> None:
    passed_on = {"type": "yield", "name": "said", "template": "{{prime.approve.value}}"}
    again = when("state.prime.said.value == 'no'", step("pay"))
    steps = [ask("approve", "yes", "no"), when(IS_YES, passed_on, again)]
    assert say(steps, {"step": "pay", "at_most": 0}).result == UNDECIDED
    # Alone, it says what the one before it can.
    never = {"step": "pay", "at_most": 0}
    assert say([ask("approve", "yes", "no"), passed_on, again], never).result == BROKEN
    assert say([ask("approve", "yes", "never"), passed_on, again], never).result == UNDECIDED
    assert say([step("approve"), passed_on, again], never).result == BROKEN


def cel(expr: str, **keys: Any) -> dict[str, Any]:
    params = {"expr": expr, **{name: keys.pop(name) for name in ("strict", "schema") if name in keys}}
    return {"type": "tool", "name": "ok", "provider": "cel", "params": params, **keys}


def test_what_an_expect_reads_in_the_state_is_followed() -> None:
    asks, pay = ask("approve", "yes", "no"), step("pay")
    gate = step("gate", expect=IS_YES)
    assert holds([asks, gate, pay], AFTER_YES) == "always"
    assert holds([asks, group("checks", gate), pay], AFTER_YES) == "always"
    assert holds([asks, step("gate", expect=f"value != 'no' && {IS_YES}"), pay], AFTER_YES) == "always"
    # Nobody can answer that.
    never = step("gate", expect="state.prime.approve.value == 'perhaps'")
    assert holds([asks, never, pay], {"step": "pay", "at_most": 0}) == "always"
    assert way([asks, gate, pay], {"step": "pay", "at_most": 0}) == [
        "approve somebody answers: yes", "gate runs", "pay runs",
    ]  # fmt: skip
    # Where the run goes on after a failure, it is no gate.
    for other in (step("gate", expect=IS_YES, on_error="skip"), group("checks", gate, on_error="skip")):
        assert way([asks, other, pay], AFTER_YES)[0] == "approve somebody answers: no"
    # Each attempt that it fails counts all the same.
    again = step("gate", expect=IS_YES, retries={"max_attempts": 3, "backoff_ms": 0})
    assert say([asks, again], {"step": "gate", "at_most": 2}).result == BROKEN


def test_an_expect_of_a_used_document_reads_what_it_was_given() -> None:
    inner = {
        "interface": {"inputs": {"mode": {"type": "string"}}},
        "effects": [step("gate", expect="state.input.mode == 'live'"), step("pay")],
    }
    uses = {"type": "use", "name": "ship", "inline": yaml.safe_dump(inner)}
    never = {"step": "pay", "at_most": 0}
    assert holds([{**uses, "inputs": {"mode": "dry"}}], never) == "always"
    assert say([{**uses, "inputs": {"mode": "live"}}], never).result == BROKEN
    # The `use` has an `expect`, too.
    asks = ask("approve", "yes", "no")
    used = {**uses, "inputs": {"mode": "live"}, "expect": IS_YES}
    assert holds([asks, used, step("send")], {**AFTER_YES, "step": "send"}) == "always"


def test_what_cel_works_out_is_followed() -> None:
    asks, pay = ask("approve", "yes", "no"), step("pay")
    for expr in (IS_YES, f"!({IS_YES.replace('==', '!=')})", f"{IS_YES} && true"):
        assert holds([asks, cel(expr), when("state.prime.ok.value", pay)], AFTER_YES) == "always"
    assert way([asks, cel(IS_YES), when("!state.prime.ok.value", pay)], AFTER_YES)[:2] == [
        "approve somebody answers: no", "ok gives false",
    ]  # fmt: skip
    # Its own `expect` can ask about that.
    assert holds([asks, cel(IS_YES, expect="value == true"), pay], AFTER_YES) == "always"
    # It is true or false, and null if the step isn't there.
    never = {"step": "pay", "at_most": 0}
    assert holds([asks, cel(IS_YES), when("state.prime.ok.value == 'yes'", pay)], never) == "always"
    nothing = when(None, asks, name="maybe")
    of_it = cel("state.prime.maybe.approve.value == 'yes'")
    is_null = step("gate", expect="state.prime.ok.value == null")
    assert holds([asks, cel(IS_YES), is_null, pay], never) == "always"
    assert say([nothing, of_it, is_null, pay], never).result == BROKEN
    # With `strict`, that is a failure.
    of_it["params"]["strict"] = True
    assert holds([nothing, of_it, pay], {"step": "pay", "only_after": "approve"}) == "always"


REGEX = {"type": "tool", "name": "ok", "provider": "regex"}
SAYS_YES = when("state.prime.ok.value == 'yes'", step("pay"))


@pytest.mark.parametrize(
    "steps",
    [
        pytest.param([cel("state.prime.approve.value"), SAYS_YES], id="cel, a value"),
        pytest.param(
            [
                {"type": "tool", "name": "ok", "provider": "json",
                 "params": {"mode": "parse", "input": "{{prime.approve.value}}"}},
                SAYS_YES,
            ],
            id="json, in a template",
        ),
        pytest.param(
            [
                {**REGEX, "params": {"mode": "search", "pattern": "yes", "input": {"from": "prime.approve.value"}},
                 "expect": "value != null"},
                step("pay"),
            ],
            id="regex, with an expect",
        ),
        pytest.param(
            [step("gate", expect="state.prime.approve.value == state.input.wanted"), step("pay")],
            id="an expect that compares two values",
        ),
    ],
)  # fmt: skip
def test_what_a_step_makes_of_an_answer_isn_t_something_new(steps: list[Any]) -> None:
    """No run has to break these rules. So they aren't called broken, and the document runs."""
    steps = [ask("approve", "yes", "no"), *steps]
    found = say(steps, AFTER_YES)
    assert (found.result, found.way[-1].step) == (UNDECIDED, steps[-1].get("name", "pay"))


def test_an_expect_and_a_condition_ask_about_the_same_meta() -> None:
    steps = [
        step("check", expect="meta.exit_code == 0"),
        when("state.prime.check.meta.exit_code != 0", step("pay")),
    ]
    assert holds(steps, {"step": "pay", "at_most": 0}) == "always"


def test_a_loop_whose_items_are_called_input(tmp_path: Path) -> None:
    """Then `input.who` is in the item, also where the document has an input of that name."""
    body = loop(step("pay"), name="each", each={"in": "input.who", "as": "it"})
    child = {
        "interface": {"inputs": {"all": {"type": "array"}, "who": {"type": "array"}}},
        "effects": [loop(body, name="outer", each={"in": "input.all", "as": "input"})],
    }
    given = {"all": [{"who": [1, 2, 3]}], "who": [1]}
    uses = {"type": "use", "name": "u", "inline": yaml.safe_dump(child), "inputs": given}
    assert say([uses], {"step": "pay", "at_most": 1}).result != HOLDS


def test_nobody_says_that_a_step_gives_what_it_may_not_be_able_to_give() -> None:
    never = {"step": "pay", "at_most": 0}
    asks, passed_on = ask("approve", "yes", "no"), cel("state.prime.approve.value")
    other = when("state.prime.ok.value == 'perhaps'", step("pay"))
    assert say([asks, passed_on, other], never).result == UNDECIDED
    # Of a program, it could be anything.
    assert say([step("approve"), passed_on, other], never).result == BROKEN


def test_what_cel_can_t_work_out_fails() -> None:
    steps = [parsed("count", on_error="skip"), cel("state.prime.count.value > 1"), step("pay")]
    assert way(steps, {"step": "pay", "always": True}) == [
        'count gives "another text"', "ok fails", "the end pay never ran",
    ]  # fmt: skip
    # Every text can be compared with one. Another tool can always fail.
    steps = [step("count", on_error="skip"), cel("state.prime.count.value == 'a'"), step("pay")]
    assert say(steps, {"step": "pay", "always": True}).result == UNDECIDED


def test_what_a_used_document_works_out_comes_from_around_it() -> None:
    inner = {
        "interface": {"inputs": {"said": {"type": "string"}}},
        "effects": [
            {**REGEX, "params": {"mode": "search", "pattern": "yes", "input": "{{input.said}}"}},
            when("state.prime.ok.value != null", step("pay")),
        ],
    }
    for said in ("{{prime.approve.value}}", {"from": "prime.approve.value"}, "no"):
        uses = {"type": "use", "name": "u", "inline": yaml.safe_dump(inner), "inputs": {"said": said}}
        assert say([ask("approve", "yes", "no"), uses], AFTER_YES).result == UNDECIDED


def test_a_value_with_too_many_fields_to_follow_answers_a_question_once() -> None:
    fields = " && ".join(f"value.f{n} == {n}" for n in range(12))
    steps = [parsed("check", expect=fields), when("state.prime.check.value.f1 != 1", step("pay"))]
    assert say(steps, {"step": "pay", "at_most": 0}).result == UNDECIDED


def test_an_expect_and_a_condition_ask_about_the_same_value() -> None:
    steps = [
        step("check", expect="value == 'ok'"), step("other"),
        when("state.prime.check.value == state.prime.other.value && state.prime.other.value == 'no'", step("pay")),
    ]  # fmt: skip
    assert say(steps, {"step": "pay", "at_most": 0}).result == UNDECIDED
