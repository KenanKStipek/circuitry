"""Steps that write the node of another one: two with one name in a group, and each pass
of a loop without a name. ``meta.writes`` says who wrote it, and has what was there, so
a run from any of them begins with the state as it was then (#1106).
"""

from __future__ import annotations

import json
import random
import re
from pathlib import Path
from typing import Any

import pytest
import yaml
from random_run_from_documents import INPUT, document, prompts
from run_from_cases import saved, start

from circuitry.adapters.base import GenerateResult

DRAFT_THEN_REVISE = """
effects:
  - {type: prompt, name: s, template: "draft"}
  - {type: prompt, name: x, template: "{{input.x}} check {{s.value}}"}
  - type: if
    if: {mode: cel, expr: "true"}
    then: [{type: prompt, name: s, template: "revise {{x.value}}"}]
  - {type: prompt, name: z, template: "z {{s.value}}"}
"""
INNER_THEN_OUTER = """
effects:
  - type: if
    if: {mode: cel, expr: "true"}
    then: [{type: prompt, name: s, template: "inner"}]
  - {type: prompt, name: x, template: "{{input.x}} x {{s.value}}"}
  - {type: prompt, name: s, template: "outer"}
  - {type: prompt, name: z, template: "z {{s.value}}"}
"""
LATE_IN_AN_IF = """
effects:
  - {type: prompt, name: s, template: "outer"}
  - type: if
    if: {mode: cel, expr: "true"}
    then:
      - {type: prompt, name: x, template: "x"}
      - {type: prompt, name: y, template: "y {{s.value}}"}
      - {type: prompt, name: s, template: "inner"}
  - {type: prompt, name: z, template: "z {{s.value}}"}
"""
REPAIR = """
effects:
  - type: loop
    max_iterations: 3
    each: {in: input.files, as: file}
    body:
      - {type: prompt, name: patch, template: "patch {{file}} after {{review.value}}"}
      - {type: prompt, name: review, template: "review {{file}}"}
  - {type: prompt, name: z, template: "z {{review.value}}"}
"""
EACH_PASS_OVER_THE_LAST = """
effects:
  - {type: prompt, name: a, template: "a"}
  - type: loop
    max_iterations: 3
    each: {in: input.files, as: file}
    body: [{type: prompt, name: a, template: "{{file}} {{a.value}}"}]
  - {type: prompt, name: z, template: "z {{a.value}}"}
"""
PLAN_THEN_REPAIR = """
effects:
  - {type: prompt, name: plan, template: "plan"}
  - {type: prompt, name: check, template: "check {{plan.value}}"}
  - type: loop
    max_iterations: 3
    each: {in: input.files, as: n}
    body:
      - {type: prompt, name: plan, template: "plan {{n}} after {{check.value}}"}
      - {type: prompt, name: check, template: "check {{plan.value}}"}
  - {type: prompt, name: z, template: "z {{check.value}}"}
"""
GROUP_IN_A_LOOP = """
effects:
  - type: loop
    max_iterations: 3
    each: {in: input.files, as: file}
    body:
      - type: dynamic
        name: g
        effects:
          - {type: prompt, name: a, template: "a {{file}} {{b.value}}"}
          - {type: prompt, name: b, template: "b {{file}}"}
  - {type: prompt, name: z, template: "z"}
"""
TREE_IN_A_LOOP = """
effects:
  - type: loop
    max_iterations: 3
    each: {in: input.files, as: file}
    body:
      - type: dynamic
        name: g
        flow: tree
        max_concurrency: 1
        effects:
          - {type: prompt, name: a, template: "a {{file}} {{a.value}}"}
          - {type: prompt, name: b, template: "b {{file}} {{b.value}}"}
          - type: loop
            max_iterations: 2
            each: {in: input.files, as: n, truncate: true}
            body: [{type: prompt, name: c, template: "c {{n}} {{c.value}}"}]
  - {type: prompt, name: z, template: "z {{prime.g.a.value}}"}
"""
FINALLY = """
effects:
  - type: dynamic
    name: g
    effects:
      - {type: if, if: {mode: cel, expr: "true"}, then: [{type: prompt, name: s, template: "s"}]}
      - {type: prompt, name: x, template: "x {{s.value}}"}
    finally: [{type: prompt, name: s, template: "clean {{s.value}}"}]
  - {type: prompt, name: z, template: "z {{prime.g.s.value}}"}
"""
LOOP_THEN_FINALLY = """
effects:
  - type: dynamic
    name: g
    effects:
      - type: loop
        max_iterations: 3
        each: {in: input.files, as: file}
        body: [{type: prompt, name: s, template: "{{file}} {{s.value}}"}]
    finally: [{type: prompt, name: s, template: "clean {{s.value}}"}]
  - {type: prompt, name: z, template: "z"}
"""
CHILD = """
runtime: {state: {record_children: true}}
effects:
  - type: use
    name: child
    inputs: {files: {from: input.files}}
    inline: |
      interface: {inputs: {files: {type: array}}, outputs: {out: prime.review.value}}
      effects:
        - type: loop
          max_iterations: 3
          each: {in: input.files, as: file}
          body:
            - {type: prompt, name: patch, template: "patch {{file}} after {{review.value}}"}
            - {type: prompt, name: review, template: "review {{file}}"}
        - type: if
          if: {mode: cel, expr: "true"}
          then: [{type: prompt, name: patch, template: "again {{patch.value}}"}]
  - {type: prompt, name: z, template: "z {{prime.child.value.out}}"}
"""
REFLECTOR_IN_A_LOOP = """
effects:
  - type: loop
    max_iterations: 3
    each: {in: input.files, as: file}
    body:
      - type: reflector
        name: r
        plan_from_step: propose
        effects:
          - {type: prompt, name: look, template: "look {{file}} {{look.value}}"}
          - {type: prompt, name: propose, template: "PLAN {{file}} {{look.value}}"}
      - {type: prompt, name: check, template: "check {{file}}"}
  - {type: prompt, name: z, template: "z"}
"""

#: A document, the step that a run starts from after a whole one, and what it asks.
AFTER_A_WHOLE_RUN = [
    (DRAFT_THEN_REVISE, "prime.x", ["good check <draft>", "revise <good check <draft>>", "z <revise <good check <draft>>>"]),
    (DRAFT_THEN_REVISE, "prime.s", ["revise <good check <draft>>", "z <revise <good check <draft>>>"]),
    (INNER_THEN_OUTER, "prime.x", ["good x <inner>", "outer", "z <outer>"]),
    (INNER_THEN_OUTER, "prime.s", ["outer", "z <outer>"]),
    (LATE_IN_AN_IF, "prime.y", ["y <outer>", "inner", "z <inner>"]),
    (REPAIR, "prime.patch", ["patch r after <review q>", "review r", "z <review r>"]),
    (REPAIR, "prime.review", ["review r", "z <review r>"]),
    (EACH_PASS_OVER_THE_LAST, "prime.a", ["r <q <p <a>>>", "z <r <q <p <a>>>>"]),
    (GROUP_IN_A_LOOP, "prime.g.a", ["a r <b q>", "b r", "z"]),
    (GROUP_IN_A_LOOP, "prime.g", ["a r <b q>", "b r", "z"]),
    (FINALLY, "prime.g.x", ["x <s>", "clean <s>", "z <clean <s>>"]),
    (FINALLY, "prime.g.s", ["s", "x <s>", "clean <s>", "z <clean <s>>"]),
    (LOOP_THEN_FINALLY, "prime.g.s", ["r <q <p >>", "clean <r <q <p >>>", "z"]),
    (CHILD, "prime.child.review", ["review r", "again <patch r after <review q>>", "z <review r>"]),
    (CHILD, "prime.child.patch", ["again <patch r after <review q>>", "z <review r>"]),
]


def files(x: str = "good", *names: str) -> dict[str, Any]:
    return {"input": {"files": list(names or "pqr"), "x": x}}


@pytest.mark.parametrize(("text", "step", "expected"), AFTER_A_WHOLE_RUN)
def test_a_step_finds_what_it_found_then(
    tmp_path: Path, text: str, step: str, expected: list[str]
) -> None:
    whole, before = start(tmp_path, text, files())
    assert whole.ok, whole.error
    assert before.asked[-len(expected) :] == expected
    again, now = start(tmp_path, text, saved(whole), from_path=step)
    assert again.ok, again.error
    assert now.asked == expected
    # Only the numbers of the steps that ran again can differ, and not their order.
    assert without_times(saved(again)["prime"]) == without_times(saved(whole)["prime"])


@pytest.mark.parametrize(
    ("step", "expected"),
    [
        ("prime.g.a", "a r <a q <a p >>"),
        ("prime.g.b", "b r <b q <b p >>"),
        ("prime.g.c", "c q <c p <c q <c p <c q <c p >>>>>"),
    ],
)
def test_a_branch_finds_what_the_pass_before_left(
    tmp_path: Path, step: str, expected: str
) -> None:
    whole, before = start(tmp_path, TREE_IN_A_LOOP, files())
    assert whole.ok, whole.error
    again, now = start(tmp_path, TREE_IN_A_LOOP, saved(whole), from_path=step)
    assert again.ok, again.error
    assert expected in before.asked
    assert now.asked == [expected, "z <a r <a q <a p >>>"]


def without_times(node: Any) -> Any:
    if isinstance(node, dict):
        return {
            key: without_times(value)
            for key, value in node.items()
            if not key.endswith("_at") and key not in ("attempts", "progress")
        }
    return [without_times(value) for value in node] if isinstance(node, list) else node


def test_a_reflector_in_a_loop_finds_the_plans_of_the_passes_before(tmp_path: Path) -> None:
    whole, before = start(tmp_path, REFLECTOR_IN_A_LOOP, files())
    assert whole.ok, whole.error
    for step, count in (("prime.r", 6), ("prime.r.inner.look", 6), ("prime.r.inner.propose", 5)):
        again, now = start(tmp_path, REFLECTOR_IN_A_LOOP, saved(whole), from_path=step)
        assert again.ok, again.error
        assert now.asked == before.asked[-count:], step
        assert len(again.state["prime"]["r"]["meta"]["iterations"]) == 3


#: What fails in the first run (an input), and what a run from a step of it does then.
AFTER_A_FAILURE = [
    (REPAIR, files("", "p", "FAIL", "r"), "prime.review", "again after prime.patch. Start there."),
    (REPAIR, files("", "p", "FAIL", "r"), "prime.patch", ["patch q after <review p>", "review q"]),
    (DRAFT_THEN_REVISE, files("FAIL"), "prime.s", ["draft", "good check <draft>"]),
    (DRAFT_THEN_REVISE, files("FAIL"), "prime.z", "never got to prime.z"),
    (INNER_THEN_OUTER, files("FAIL"), "prime.s", ["inner", "good x <inner>", "outer"]),
    (PLAN_THEN_REPAIR, files("", "p", "FAIL", "r"), "prime.plan", ["plan q after <check <plan p after <check <plan>>>>"]),
    (PLAN_THEN_REPAIR, files("", "p", "FAIL", "r"), "prime.check", "again after prime.plan. Start there."),
    (GROUP_IN_A_LOOP, files("", "p", "FAIL", "r"), "prime.g.b", "because prime.g.a didn't finish. Start there."),
]


@pytest.mark.parametrize("option", ["from", "set"])
@pytest.mark.parametrize(("text", "state", "step", "expected"), AFTER_A_FAILURE)
def test_a_node_that_an_earlier_step_left_is_not_taken_for_the_step(
    tmp_path: Path, text: str, state: Any, step: str, expected: list[str] | str, option: str
) -> None:
    broken, _ = start(tmp_path, text, state)
    assert not broken.ok
    healed = {**saved(broken), **files("good", "p", "q", "r")}
    if option == "from":
        again, now = start(tmp_path, text, healed, from_path=step)
    else:
        again, now = start(tmp_path, text, healed, set_values=((step, "mine"),))
    if isinstance(expected, str):
        assert expected in str(again.error)
        assert now.asked == []
        return
    assert again.ok, again.error
    if option == "from":
        assert now.asked[: len(expected)] == expected
    else:
        assert expected[0] not in now.asked


def test_a_run_up_to_a_step_resumes_after_it_whatever_its_name(tmp_path: Path) -> None:
    whole, before = start(tmp_path, DRAFT_THEN_REVISE, files())
    for step, left in (("prime.x", 2), ("prime.z", 0)):
        stopped, _ = start(tmp_path, DRAFT_THEN_REVISE, files(), until_path=step)
        rest, now = start(tmp_path, DRAFT_THEN_REVISE, saved(stopped), resume=True)
        assert rest.ok, rest.error
        assert now.asked == before.asked[len(before.asked) - left :]
        assert rest.state["prime"]["s"]["value"] == whole.state["prime"]["s"]["value"]


def test_only_a_group_that_can_write_a_node_again_says_who_wrote_it(tmp_path: Path) -> None:
    whole, _ = start(tmp_path, PLAN_THEN_REPAIR, files("", "p", "q"))
    writes = saved(whole)["prime"]["meta"]["writes"]
    assert [(name, entry["by"], entry["n"]) for name, entry in writes.items()] == [
        ("plan", "2.body.0", 5),
        ("check", "2.body.1", 6),
        ("z", "3", 7),
    ]
    # `check` of pass 1 began last after the `plan` of it, which read that of pass 0.
    before = writes["check"]["before"]
    assert [(v["by"], v["n"], v["to"]) for v in before] == [("2.body.1", 4, 6)]
    assert before[0]["node"]["value"] == "<check <plan p after <check <plan>>>>"

    named = PLAN_THEN_REPAIR.replace("  - type: loop\n", "  - type: loop\n    name: repair\n")
    whole, _ = start(tmp_path, named, files())
    assert '"writes"' not in json.dumps(saved(whole))


def test_a_named_loop_has_the_writes_of_its_passes(tmp_path: Path) -> None:
    text = """
effects:
  - type: loop
    name: l
    max_iterations: 3
    each: {in: input.files, as: file}
    body:
      - {type: prompt, name: s, template: "{{file}}"}
      - {type: prompt, name: x, template: "x {{s.value}}"}
      - {type: if, if: {mode: cel, expr: "true"}, then: [{type: prompt, name: s, template: "s {{x.value}}"}]}
"""
    whole, before = start(tmp_path, text, files())
    assert sorted(saved(whole)["prime"]["l"]["meta"]["writes"]) == [
        f"iter_{n}.{name}" for n in range(3) for name in "sx"
    ]
    again, now = start(tmp_path, text, saved(whole), from_path="prime.l.iter_1.x")
    assert again.ok, again.error
    assert now.asked == before.asked[4:]


class Numbered:
    """Answers each question with another text, and breaks at the one that it is told."""

    name = "numbered"

    def __init__(self, breaks_at: int | None = None, first: int = 0) -> None:
        self.asked: list[str] = []
        self._breaks_at = breaks_at
        self._first = first

    def generate(self, *, prompt: str, **_: Any) -> GenerateResult:
        number = len(self.asked)
        self.asked.append(prompt)
        if number == self._breaks_at:
            raise RuntimeError("no reply")
        # Without the number, the answers would be the same in two passes.
        text = f"{abs(hash(plain(prompt))) % 10**6}#{self._first + number}"
        return GenerateResult(text=text, raw={}, tokens_sent=1, tokens_received=1)


def plain(prompt: str) -> str:
    return re.sub(r"#\d+", "", prompt)


def ask(
    tmp_path: Path, text: str, state: Any = None, breaks_at: int | None = None, **how: Any
) -> tuple[Any, list[str]]:
    adapter = Numbered(breaks_at, 0 if state is None else 1000)
    result, _ = start(tmp_path, text, state or {"input": INPUT}, adapter=adapter, **how)
    return result, adapter.asked


#: Why a run may not start from a step whose node is there: an earlier pass left it.
_ALSO_REFUSED = "took the '(then|else)' branch of"
_REFUSED = f"{_ALSO_REFUSED}|again after|didn't finish\\. Start there\\."


@pytest.mark.parametrize("seeds", [range(n, n + 10) for n in range(0, 40, 10)], ids=str)
def test_a_run_from_any_step_of_a_random_document_asks_what_was_asked_then(
    tmp_path: Path, seeds: range
) -> None:
    problems = []
    for seed in seeds:
        rng = random.Random(seed)
        text = yaml.safe_dump(document(rng), sort_keys=False)
        whole, asked = ask(tmp_path, text)
        assert whole.ok, (seed, whole.error)
        for breaks_at in (None, rng.randrange(len(asked)) if asked else None):
            first = whole if breaks_at is None else ask(tmp_path, text, breaks_at=breaks_at)[0]
            state = saved(first)
            for step in sorted(prompts(state["prime"])):
                node = state
                for part in step.split("."):
                    node = node[part]
                failed = node["meta"].get("error")
                number = breaks_at if failed else int(node["value"].partition("#")[2])
                again, now = ask(tmp_path, text, state, from_path=step)
                if not again.ok:
                    may = _ALSO_REFUSED if number == breaks_at or breaks_at is None else _REFUSED
                    if now or not re.search(may, str(again.error)):
                        problems.append(f"seed {seed}, broke at {breaks_at}, {step}: {again.error}")
                elif [plain(p) for p in now] != [plain(p) for p in asked[number:]]:
                    problems.append(f"seed {seed}, broke at {breaks_at}, {step}: asked {now}")
    assert not problems, "\n".join(problems)


def without_writes(node: Any) -> Any:
    """*node* as an older version saved it."""
    if isinstance(node, dict):
        return {key: without_writes(value) for key, value in node.items() if key != "writes"}
    return [without_writes(value) for value in node] if isinstance(node, list) else node


NAMED_WITH_A_LOOP = """
effects:
  - {type: prompt, name: first, template: "first"}
  - type: loop
    name: l
    max_iterations: 3
    each: {in: input.files, as: file}
    body:
      - type: loop
        max_iterations: 2
        while: {mode: cel, expr: "true"}
        body: [{type: prompt, name: s, template: "s {{file}} {{s.value}}"}]
      - {type: prompt, name: x, template: "x {{file}}"}
  - {type: prompt, name: z, template: "z"}
"""


def test_a_state_that_does_not_say_who_wrote_a_node(tmp_path: Path) -> None:
    whole, _ = start(tmp_path, REPAIR, files())
    old = without_writes(saved(whole))
    # What `z` read may be gone, too.
    for how in ({"from_path": "prime.z"}, {"set_values": (("prime.review", "mine"),)}):
        again, now = start(tmp_path, REPAIR, old, **how)
        assert now.asked == []
        assert (
            "The run can have written these more than once: prime.patch, prime.review. "
            "The state doesn't say what was there before, as it is from an older version or "
            "for another document. Run the document again."
        ) in str(again.error)

    whole, before = start(tmp_path, NAMED_WITH_A_LOOP, files())
    old = without_writes(saved(whole))
    again, now = start(tmp_path, NAMED_WITH_A_LOOP, old, from_path="prime.l.iter_1.x")
    assert "more than once: prime.l.iter_1.s." in str(again.error)
    assert "Start at prime.l.iter_1." in str(again.error)
    # A group whose nodes are written once goes on as before.
    for step in ("prime.l.iter_1", "prime.l", "prime.first"):
        again, now = start(tmp_path, NAMED_WITH_A_LOOP, old, from_path=step)
        assert again.ok, again.error
        assert now.asked == before.asked[-len(now.asked) :]


def test_a_state_that_does_not_say_who_wrote_a_node_resumes_as_before(tmp_path: Path) -> None:
    broken, _ = start(tmp_path, DRAFT_THEN_REVISE.replace("z {{", "{{input.x}} z {{"), files("FAIL"))
    old = {**without_writes(saved(broken)), **files()}
    again, now = start(tmp_path, DRAFT_THEN_REVISE, old, resume=True)
    assert again.ok, again.error
    assert now.asked[0] == "good check <draft>"
    # Half of the notes would be wrong ones.
    assert "writes" not in again.state["prime"]["meta"]


def _entry(**change: Any) -> dict[str, Any]:
    return {"by": "0.body.0", "n": 5, **change}


BAD_WRITES = [
    [],
    "patch",
    {"patch": 5},
    {"patch": _entry(by=0)},
    {"patch": _entry(by="there")},
    {"patch": _entry(by="0.body.²")},
    {"patch": _entry(by=None)},
    {"patch": _entry(n="5")},
    {"patch": _entry(n=True)},
    {"patch": _entry(n=0)},
    {"patch": _entry(n=2**60)},
    {"patch": _entry(before={})},
    {"patch": _entry(before=[[]])},
    {"patch": _entry(before=[_entry(n=3)])},
    {"patch": _entry(before=[_entry(n=3, to=6)])},
    {"patch": _entry(before=[_entry(n=3, to=3)])},
    {"patch": _entry(before=[_entry(n=3, to=4, node="p")])},
    {"patch": _entry(before=[_entry(n=5, to=5, node={})])},
    {"patch": _entry(before=[{"by": None, "n": 0, "to": 2}, _entry(n=1, to=2, node={})])},
    # Of another document: `patch` isn't there, and there is no such step.
    {"patch": _entry(by="0.body.1")},
    {"patch": _entry(by="7")},
    {"nope": _entry()},
    {"iter_0.patch": _entry(by="iter_0.0")},
]


@pytest.mark.parametrize("writes", BAD_WRITES, ids=lambda w: json.dumps(w)[:60])
def test_writes_that_no_run_has_left_count_as_none(tmp_path: Path, writes: Any) -> None:
    broken, _ = start(tmp_path, REPAIR, files("", "p", "FAIL", "r"))
    state = {**saved(broken), **files()}
    state["prime"]["meta"]["writes"] = writes
    again, now = start(tmp_path, REPAIR, state, from_path="prime.patch")
    assert "The state doesn't say what was there before" in str(again.error)
    assert now.asked == []
    again, now = start(tmp_path, REPAIR, state, resume=True)
    assert again.ok, again.error
    assert now.asked[0] == "patch p after <review p>"
    again, _ = start(tmp_path, REPAIR, state, resume=True, until_path="prime.review")
    assert again.ok, again.error


def test_a_step_that_a_finally_wrote_over(tmp_path: Path) -> None:
    whole, _ = start(tmp_path, FINALLY, files())
    how = {"from_path": "prime.z", "set_values": (("prime.g.s", "mine"),)}
    again, now = start(tmp_path, FINALLY, saved(whole), **how)
    assert "A step in the 'finally:' of prime.g wrote over it." in str(again.error)
    assert now.asked == []
    again, now = start(tmp_path, FINALLY, saved(whole), set_values=(("prime.g.s", "mine"),))
    assert now.asked == ["x mine", "clean mine", "z <clean mine>"]


def test_a_disabled_step_wrote_the_node_too(tmp_path: Path) -> None:
    text = """
effects:
  - {type: prompt, name: s, template: "s"}
  - {type: prompt, name: x, template: "x {{s.value}}"}
  - {type: if, if: {mode: cel, expr: "true"}, then: [{type: prompt, name: s, template: "again"}]}
  - {type: prompt, name: z, template: "z {{s.value}}"}
"""
    (tmp_path / "profiles").mkdir()
    (tmp_path / "profiles" / "short.yml").write_text("effects: {s: {enabled: false}}\n")
    whole, before = start(tmp_path, text, files(), profile_name="short")
    assert whole.ok, whole.error
    assert before.asked == ["x ", "z "]
    again, now = start(tmp_path, text, saved(whole), from_path="prime.x")
    assert now.asked == ["x ", "again", "z <again>"], again.error


def test_a_use_that_a_later_step_wrote_over_is_not_run_again(tmp_path: Path) -> None:
    use = '{type: use, name: s, inline: "effects: [{type: prompt, name: %s, template: %s}]"}'
    text = f"""
effects:
  - {use % ("a", "a")}
  - {{type: if, if: {{mode: cel, expr: "true"}}, then: [{use % ("b", "b")}]}}
  - {{type: if, if: {{mode: cel, expr: "true"}}, then: [{use % ("c", "'{{input.x}} c'")}]}}
"""
    broken, _ = start(tmp_path, text, files("FAIL"))
    again, now = start(tmp_path, text, {**saved(broken), **files()}, resume=True)
    assert again.ok, again.error
    assert now.asked == ["good c"]


def test_a_resumed_run_never_goes_into_the_group_of_another_step(tmp_path: Path) -> None:
    text = """
effects:
  - type: dynamic
    name: g
    on_error: continue
    effects:
      - {type: prompt, name: a, template: "first a"}
      - {type: prompt, name: b, template: "{{input.b}} b"}
  - type: if
    if: {mode: cel, expr: "true"}
    then:
      - type: dynamic
        name: g
        effects:
          - {type: prompt, name: a, template: "second a"}
          - {type: prompt, name: b, template: "second b"}
  - {type: prompt, name: z, template: "{{input.z}} z {{prime.g.a.value}}"}
"""
    broken, _ = start(tmp_path, text, {"input": {"b": "FAIL", "z": "FAIL"}})
    healed = {**saved(broken), "input": {"b": "good", "z": "good"}}
    again, now = start(tmp_path, text, healed, resume=True)
    assert again.ok, again.error
    # The group that failed runs again, and so does everything after it.
    assert now.asked == ["first a", "good b", "second a", "second b", "good z <second a>"]


def test_what_a_step_found_may_be_gone_after_a_second_start(tmp_path: Path) -> None:
    text = """
effects:
  - type: loop
    max_iterations: 3
    each: {in: input.files, as: file}
    body:
      - {type: prompt, name: a, template: "a {{file}} {{c.value}}"}
      - {type: prompt, name: b, template: "b {{file}} {{c.value}}"}
      - {type: prompt, name: c, template: "c {{file}}"}
  - {type: prompt, name: z, template: "z"}
"""
    whole, before = start(tmp_path, text, files())
    asked = before.asked
    problems = []
    for first in "abc":
        for then in "abc":
            part, _ = start(
                tmp_path, text, saved(whole), from_path=f"prime.{first}", until_path=f"prime.{first}"
            )
            assert part.ok, part.error
            again, now = start(tmp_path, text, saved(part), from_path=f"prime.{then}")
            if again.ok and now.asked != asked[-len(now.asked) :]:
                problems.append(f"{first}, {then}: {now.asked}")
            elif not again.ok and "isn't in the state any more" not in str(again.error):
                assert "Start there." in str(again.error)
    assert not problems, "\n".join(problems)
