"""What ``--from``, ``--set`` and ``--until`` do where the way to the step isn't
plain (#1106): failures that were passed over, groups that start again, states
that don't say enough, and what is told about it."""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest
from run_from_cases import STOPS, TWO_WITH_ONE_NAME

from circuitry.adapters.base import GenerateResult
from circuitry.cli.runtime_shim import RunRequest, RunResult, run
from circuitry.core.rewind import still_runs
from circuitry.core.saved_state import dumps_saved_state


class Replies:
    """Answers ``<prompt>``, fails on a prompt with FAIL in it, and notes both."""

    name = "replies"

    def __init__(self) -> None:
        self.asked: list[str] = []

    def generate(self, *, prompt: str, **_: Any) -> GenerateResult:
        self.asked.append(prompt)
        if "FAIL" in prompt:
            raise RuntimeError("no reply")
        text = f"<{prompt}>"
        if "'yes' or 'no'" in prompt:
            self.asked[-1] = "?"
            text = "yes" if "MORE" in prompt else "no"
        return GenerateResult(text=text, raw={}, tokens_sent=10, tokens_received=1, cost_usd=0.5)


def start(tmp_path: Path, document: str, state: Any = None, **how: Any) -> tuple[RunResult, list[str]]:
    path = tmp_path / "doc.yml"
    path.write_text(document, encoding="utf-8")
    adapter = Replies()
    result = run(
        RunRequest(
            orchestration_path=path,
            adapter=adapter,  # type: ignore[arg-type]
            model_override="m",
            initial_state=json.loads(json.dumps(state or {"input": {"word": "w"}})),
            state_path=None,
            out_path=None,
            dry_run=False,
            validate_only=False,
            skip_preflight=True,
            **how,
        )
    )
    return result, adapter.asked


def saved(result: RunResult) -> Any:
    return json.loads(dumps_saved_state(result.state, pretty=False))


def last_run(result: RunResult) -> Any:
    return result.state["runtime"]["last_run"]


WHILE = """
effects:
  - {type: prompt, name: a, template: "a"}
  - type: loop
    name: fix
    min_iterations: 1
    max_iterations: 4
    while: {mode: model, template: "{{review.value}}?"}
    body:
      - {type: prompt, name: patch, template: "patch {{iter.index}}"}
      - {type: prompt, name: review, template: "review {{patch.value}}"}
  - {type: prompt, name: z, template: "z {{prime.fix.last.review.value}}"}
"""


def test_a_loop_goes_on_after_a_review_that_was_set(tmp_path: Path) -> None:
    first, asked = start(tmp_path, WHILE)
    assert asked == ["a", "patch 0", "review <patch 0>", "?", "z <review <patch 0>>"]
    again, asked = start(
        tmp_path, WHILE, saved(first), set_values=(("prime.fix.iter_0.review", "MORE"),)
    )
    assert asked == ["?", "patch 1", "review <patch 1>", "?", "z <review <patch 1>>"]
    review = again.state["prime"]["fix"]["iter_0"]["review"]
    assert (review["value"], review["meta"]["edited"]) == ("MORE", True)
    assert again.state["prime"]["fix"]["meta"]["completed_passes"] == [0, 1]


def test_set_and_until_on_one_step_ask_the_question_after_it_and_no_more(tmp_path: Path) -> None:
    first, _ = start(tmp_path, WHILE)
    step = "prime.fix.iter_0.review"
    for value in ("MORE", "enough"):
        again, asked = start(
            tmp_path, WHILE, saved(first), set_values=((step, value),), until_path=step
        )
        assert again.ok, again.error
        assert asked == ["?"]
        assert last_run(again)["stopped_after"] == step
        assert "z" not in again.state["prime"]


def test_a_value_that_is_set_before_the_step_that_the_run_starts_from(tmp_path: Path) -> None:
    first, _ = start(tmp_path, WHILE)
    again, asked = start(
        tmp_path,
        WHILE,
        saved(first),
        from_path="prime.fix.iter_0.review",
        set_values=(("prime.fix.iter_0.patch", "mine"),),
    )
    assert asked == ["review mine", "?", "z <review mine>"]
    assert last_run(again)["from"]["edited"] == ["prime.fix.iter_0.patch"]
    late, asked = start(
        tmp_path,
        WHILE,
        saved(first),
        from_path="prime.fix.iter_0.patch",
        set_values=(("prime.fix.iter_0.review", "mine"),),
    )
    assert "comes after it or is it" in str(late.error)
    assert asked == []


def test_what_is_reused_and_what_is_spent_are_the_whole_run(tmp_path: Path) -> None:
    first, _ = start(tmp_path, WHILE)
    whole = last_run(first)["totals"]
    for step in ("a", "fix.iter_0.patch", "fix.iter_0.review", "z"):
        again, _ = start(tmp_path, WHILE, saved(first), from_path=f"prime.{step}")
        spent, reused = last_run(again)["totals"], last_run(again)["reused"]
        for field in ("tokens_sent", "tokens_received", "cost_usd"):
            total = spent.get(field, 0) + reused.get(field, 0)
            # The answer that ended the loop is asked for again, but for the last step.
            assert total == whole[field], (step, field)


PASSED_OVER = """
effects:
  - {type: prompt, name: a, template: "a"}
  - type: dynamic
    name: g
    on_error: continue
    effects:
      - {type: prompt, name: b, template: "b"}
      - {type: prompt, name: c, template: "FAIL"}
      - {type: prompt, name: d, template: "d"}
    finally:
      - {type: prompt, name: clean, template: "clean"}
  - {type: prompt, name: e, template: "e"}
  - {type: prompt, name: f, template: "f"}
"""


def test_a_failure_that_was_passed_over_is_reused_like_everything_before_the_step(
    tmp_path: Path,
) -> None:
    first, asked = start(tmp_path, PASSED_OVER)
    assert first.ok, first.error
    assert asked == ["a", "b", "FAIL", "clean", "e", "f"]
    again, asked = start(tmp_path, PASSED_OVER, saved(first), from_path="prime.f")
    assert asked == ["f"]
    assert again.state["prime"]["g"]["meta"]["error"] == first.state["prime"]["g"]["meta"]["error"]
    # From inside the group: its `finally` runs as always.
    _, asked = start(tmp_path, PASSED_OVER, saved(first), from_path="prime.g.c")
    assert asked == ["FAIL", "clean", "e", "f"]
    never, asked = start(tmp_path, PASSED_OVER, saved(first), from_path="prime.g.d")
    assert "The run never got to prime.g.d. The run got to: prime.g.b, prime.g.c." in str(never.error)
    assert asked == []


def test_a_step_that_failed_can_be_the_last_one(tmp_path: Path) -> None:
    stopped, asked = start(tmp_path, PASSED_OVER, until_path="prime.g.c")
    assert stopped.ok, stopped.error
    assert asked == ["a", "b", "FAIL", "clean"]
    assert last_run(stopped)["stopped_after"] == "prime.g.c"


def test_a_failed_value_that_is_set_heals_the_run(tmp_path: Path) -> None:
    broken = PASSED_OVER.replace("    on_error: continue\n", "")
    first, asked = start(tmp_path, broken)
    assert not first.ok
    again, asked = start(tmp_path, broken, saved(first), set_values=(("prime.g.c", "mine"),))
    assert again.ok, again.error
    assert asked == ["d", "clean", "e", "f"]
    assert again.state["prime"]["g"]["meta"]["error"] is None


RESTART = """
effects:
  - type: dynamic
    name: g
    resume: restart
    effects:
      - {type: prompt, name: b, template: "b"}
      - {type: prompt, name: c, template: "c"}
  - {type: prompt, name: skipped, template: "skipped"}
"""


def test_a_group_that_restarts_starts_again_and_says_so(tmp_path: Path) -> None:
    first, _ = start(tmp_path, RESTART)
    again, asked = start(tmp_path, RESTART, saved(first), from_path="prime.g.c")
    assert asked == ["b", "c", "skipped"]
    assert any("prime.g starts again from its first step" in w for w in again.warnings)
    refused, asked = start(tmp_path, RESTART, saved(first), set_values=(("prime.g.b", "x"),))
    assert "Set a step outside of it." in str(refused.error)
    assert asked == []


@pytest.mark.parametrize("how", ["from_path", "until_path"])
def test_a_disabled_step_is_no_place_to_begin_or_end(tmp_path: Path, how: str) -> None:
    (tmp_path / "profiles").mkdir()
    (tmp_path / "profiles" / "short.yml").write_text("effects: {skipped: {enabled: false}}\n")
    first, asked = start(tmp_path, RESTART, profile_name="short")
    assert asked == ["b", "c"]
    again, asked = start(
        tmp_path, RESTART, saved(first), profile_name="short", **{how: "prime.skipped"}
    )
    assert "prime.skipped is disabled, so it never runs." in str(again.error)
    assert asked == []


USE = """
runtime: {state: {record_children: false}}
effects:
  - type: use
    name: child
    inline: |
      interface: {inputs: {}, outputs: {out: prime.two.value}}
      effects:
        - {type: prompt, name: one, template: "one"}
        - {type: prompt, name: two, template: "two"}
  - {type: prompt, name: z, template: "z"}
"""


def test_a_step_in_a_use_without_recorded_children(tmp_path: Path) -> None:
    first, _ = start(tmp_path, USE)
    again, asked = start(tmp_path, USE, saved(first), from_path="prime.child.two")
    assert "'runtime.state.record_children: true'" in str(again.error)
    assert "Start at prime.child" in str(again.error)
    assert asked == []
    _, asked = start(tmp_path, USE, saved(first), from_path="prime.child")
    assert asked == ["one", "two", "z"]


UNNAMED = """
effects:
  - {type: prompt, name: a, template: "a"}
  - type: if
    if: {mode: model, template: "MORE?"}
    then:
      - {type: prompt, name: b, template: "b"}
      - {type: prompt, name: c, template: "c"}
    else:
      - {type: prompt, name: b, template: "other"}
      - {type: prompt, name: d, template: "d"}
  - {type: prompt, name: e, template: "e"}
"""


def test_a_state_from_before_unnamed_groups_left_a_record(tmp_path: Path) -> None:
    first, _ = start(tmp_path, UNNAMED)
    old = saved(first)
    del old["prime"]["meta"]["unnamed"]
    _, asked = start(tmp_path, UNNAMED, old, from_path="prime.c")
    assert asked == ["c", "e"]
    either, asked = start(tmp_path, UNNAMED, old, from_path="prime.b")
    assert "doesn't say which branch of the 'if' ran" in str(either.error)
    assert asked == []
    _, asked = start(tmp_path, UNNAMED, old, from_path="prime.e")
    assert asked == ["e"]


TREE = """
effects:
  - type: dynamic
    name: t
    flow: tree
    on_error: continue
    effects:
      - {type: prompt, name: x, template: "x"}
      - {type: prompt, name: y, template: "FAIL"}
      - {type: prompt, name: z, template: "z"}
  - {type: prompt, name: end, template: "end"}
"""


def test_a_branch_of_a_tree_runs_alone(tmp_path: Path) -> None:
    first, _ = start(tmp_path, TREE)
    state = saved(first)
    again, asked = start(tmp_path, TREE, state, from_path="prime.t.z")
    # The group failed, so the branch that failed in it runs, too.
    assert sorted(asked) == ["FAIL", "end", "z"]
    assert again.state["prime"]["t"]["x"] == state["prime"]["t"]["x"]


def test_a_step_with_a_new_input(tmp_path: Path) -> None:
    document = """
effects:
  - {type: prompt, name: a, template: "a {{input.word}}"}
  - {type: prompt, name: b, template: "b {{input.word}}"}
"""
    first, _ = start(tmp_path, document)
    state = {**saved(first), "input": {"word": "new"}}
    again, asked = start(tmp_path, document, state, from_path="prime.b")
    assert asked == ["b new"]
    assert again.state["prime"]["a"]["value"] == "<a w>"


def test_a_tool_before_the_step_never_runs_again(tmp_path: Path) -> None:
    marks = tmp_path / "marks"
    document = f"""
effects:
  - type: loop
    name: l
    max_iterations: 3
    each: {{in: input.numbers, as: n}}
    body:
      - {{type: tool, name: send, provider: shell, params: {{command: sh, allowed_commands: [sh], args: ["-c", "echo $0 >> $1", "{{{{n}}}}", "{marks}"]}}}}
      - {{type: prompt, name: check, template: "check {{{{n}}}}"}}
"""
    first, _ = start(tmp_path, document, {"input": {"numbers": [1, 2, 3]}})
    assert first.ok, first.error
    assert marks.read_text().split() == ["1", "2", "3"]
    again, asked = start(tmp_path, document, saved(first), from_path="prime.l.iter_1.check")
    assert again.ok, again.error
    assert asked == ["check 2", "check 3"]
    assert marks.read_text().split() == ["1", "2", "3", "3"]


def test_until_a_step_that_the_run_never_gets_to(tmp_path: Path) -> None:
    result, asked = start(tmp_path, WHILE, until_path="prime.fix.iter_3.patch")
    assert result.ok
    assert asked[-1].startswith("z ")
    assert "stopped_after" not in last_run(result)
    assert any("the run never got to this step" in w for w in result.warnings)


def test_until_a_step_before_the_one_that_the_run_starts_from(tmp_path: Path) -> None:
    first, _ = start(tmp_path, WHILE)
    again, asked = start(
        tmp_path, WHILE, saved(first), from_path="prime.z", until_path="prime.a"
    )
    assert "The run starts at prime.z, so this step is reused and doesn't run." in str(again.error)
    assert asked == []


def test_the_events_tell_once_what_is_reused(tmp_path: Path) -> None:
    first, _ = start(tmp_path, WHILE)
    events = tmp_path / "events.jsonl"
    again, _ = start(tmp_path, WHILE, saved(first), from_path="prime.z", events_path=events)
    lines = [json.loads(line) for line in events.read_text(encoding="utf-8").splitlines()]
    assert [line["ev"] for line in lines[:2]] == ["run_start", "reused"]
    told = lines[1]
    assert told["from"] == last_run(again)["from"]
    assert {k: told[k] for k in last_run(again)["reused"]} == last_run(again)["reused"]
    assert {line["path"] for line in lines if "path" in line} == {"prime", "prime.z"}


@pytest.mark.parametrize(
    ("path", "sentence"),
    [
        ("a", "A step's path begins with 'prime.'"),
        ("prime", "A step's path begins with 'prime.'"),
        ("prime.nope", "There is no step 'nope' in prime. The run got to: prime.a, prime.fix, prime.z."),
        ("prime.fix.patch", "There is no pass 'patch' in prime.fix. The run got to: prime.fix.iter_0."),
        ("prime.fix.iter_9.patch", "There is no pass 'iter_9' in prime.fix."),
        ("prime.a.b", "prime.a is one step, with no steps in it."),
    ],
)
def test_a_step_that_is_not_there(tmp_path: Path, path: str, sentence: str) -> None:
    first, _ = start(tmp_path, WHILE)
    again, asked = start(tmp_path, WHILE, saved(first), from_path=path)
    assert sentence in str(again.error)
    assert asked == []


@pytest.mark.parametrize("name", STOPS)
def test_a_run_ends_after_the_step_whatever_is_around_it(tmp_path: Path, name: str) -> None:
    document, step, expected = STOPS[name]
    stopped, asked = start(tmp_path, document, until_path=step)
    assert stopped.ok, stopped.error
    asked = ["?" if "'yes' or 'no'" in prompt else prompt for prompt in asked]
    assert asked == expected
    assert last_run(stopped)["stopped_after"] == step


PLANS = """
effects:
  - type: reflector
    name: r
    max_iterations: 2
    plan_from_step: propose
    effects: [{type: prompt, name: propose, template: "PLAN"}]
  - {type: prompt, name: c, template: "c"}
"""


@pytest.mark.parametrize(
    ("step", "expected"),
    [
        ("prime.r.inner", 1),
        ("prime.r.generated.iter_0", 2),
        ("prime.r.generated.iter_0.p", 2),
        ("prime.r.generated.iter_1", 4),
        ("prime.r", 4),
    ],
)
def test_a_reflector_ends_after_its_planning_and_after_a_plan(
    tmp_path: Path, step: str, expected: int, monkeypatch: pytest.MonkeyPatch
) -> None:
    generate = Replies.generate

    def plan(self: Replies, *, prompt: str, **how: Any) -> GenerateResult:
        result = generate(self, prompt=prompt, **how)
        if "PLAN" not in prompt:
            return result
        text = "effects: [{type: prompt, name: p, template: p}]"
        return GenerateResult(text=text, raw={})

    monkeypatch.setattr(Replies, "generate", plan)
    stopped, asked = start(tmp_path, PLANS, until_path=step)
    assert stopped.ok, stopped.error
    assert len(asked) == expected
    assert last_run(stopped)["stopped_after"] == step
    reflector = stopped.state["prime"]["r"]
    assert (reflector["value"] is None) == (expected < 4)


def test_until_a_step_that_a_resumed_run_has_done(tmp_path: Path) -> None:
    document = """
effects:
  - {type: prompt, name: a, template: "a"}
  - type: dynamic
    name: g
    effects:
      - {type: prompt, name: b, template: "b"}
      - {type: prompt, name: c, template: "c"}
      - {type: prompt, name: d, template: "d"}
"""
    part, asked = start(tmp_path, document, until_path="prime.g.c")
    assert asked == ["a", "b", "c"]
    for done in ("prime.a", "prime.g.b", "prime.g.c"):
        again, asked = start(tmp_path, document, saved(part), resume=True, until_path=done)
        assert "This step is finished in the saved state" in str(again.error), done
        assert asked == []
    again, asked = start(tmp_path, document, saved(part), resume=True, until_path="prime.g.d")
    assert again.ok, again.error
    assert asked == ["d"]


def test_what_a_report_leaves_for_the_next_resume(tmp_path: Path) -> None:
    before = """
effects:
  - {type: prompt, name: a, template: "a"}
  - {type: prompt, name: c, template: "c"}
  - {type: prompt, name: d, template: "FAIL"}
"""
    first, _ = start(tmp_path, before)
    assert not first.ok
    # A report makes nothing stale, so what comes after it doesn't run again.
    report = '  - {type: report, name: r, message: "new"}\n  - {type: prompt, name: c'
    document = before.replace("  - {type: prompt, name: c", report)
    part, asked = start(tmp_path, document, saved(first), resume=True, until_path="prime.r")
    assert part.ok, part.error
    assert asked == []
    _, asked = start(tmp_path, document, saved(part), resume=True)
    assert asked == ["FAIL"]


@pytest.mark.parametrize(
    ("until", "left"),
    [
        # The run ended in the `if`, which goes on in its own steps.
        ("prime.x", ["y <inner>", "outer", "z <outer>"]),
        ("prime.y", ["outer", "z <outer>"]),
    ],
)
def test_two_steps_with_one_name_each_run_once(
    tmp_path: Path, until: str, left: list[str]
) -> None:
    stopped, _ = start(tmp_path, TWO_WITH_ONE_NAME, until_path=until)
    assert saved(stopped)["prime"]["s"]["value"] == "<inner>"
    rest, asked = start(tmp_path, TWO_WITH_ONE_NAME, saved(stopped), resume=True)
    assert rest.ok, rest.error
    assert asked == left


def test_from_the_one_of_two_steps_with_one_name_that_the_run_got_to(tmp_path: Path) -> None:
    stopped, _ = start(tmp_path, TWO_WITH_ONE_NAME, until_path="prime.y")
    state = saved(stopped)
    again, asked = start(tmp_path, TWO_WITH_ONE_NAME, state, from_path="prime.y")
    assert again.ok, again.error
    assert asked == ["y <inner>", "outer", "z <outer>"]
    assert last_run(again)["reused"]["effects"] == 2
    _, asked = start(tmp_path, TWO_WITH_ONE_NAME, state, from_path="prime.s")
    assert asked == ["inner", "x", "y <inner>", "outer", "z <outer>"]
    how = {"set_values": (("prime.s", "mine"),), "from_path": "prime.y"}
    _, asked = start(tmp_path, TWO_WITH_ONE_NAME, state, **how)
    assert asked == ["y mine", "outer", "z <outer>"]


def test_from_a_step_in_an_if_that_the_run_ended_in(tmp_path: Path) -> None:
    stopped, _ = start(tmp_path, TWO_WITH_ONE_NAME, until_path="prime.x")
    _, asked = start(tmp_path, TWO_WITH_ONE_NAME, saved(stopped), from_path="prime.s")
    assert asked == ["inner", "x", "y <inner>", "outer", "z <outer>"]
    failing = TWO_WITH_ONE_NAME.replace('name: x, template: "x"', 'name: x, template: "FAIL"')
    failed, _ = start(tmp_path, failing)
    assert not failed.ok
    _, asked = start(tmp_path, TWO_WITH_ONE_NAME, saved(failed), from_path="prime.s")
    assert asked == ["inner", "x", "y <inner>", "outer", "z <outer>"]


def test_until_a_step_in_a_use_that_is_reused(tmp_path: Path) -> None:
    document = USE.replace("record_children: false", "record_children: true")
    first, _ = start(tmp_path, document)
    again, asked = start(
        tmp_path, document, saved(first), from_path="prime.child.two", until_path="prime.child.one"
    )
    assert "so this step is reused and doesn't run" in str(again.error)
    assert asked == []


@pytest.mark.parametrize("step", ["prime.a", "prime.gate.b"])
def test_the_question_that_a_stopped_run_asked_last_counts_as_spent(
    tmp_path: Path, step: str
) -> None:
    document = """
effects:
  - {type: prompt, name: a, template: "a"}
  - type: if
    name: gate
    if: {mode: model, template: "MORE?"}
    then:
      - {type: prompt, name: b, template: "b"}
      - {type: prompt, name: c, template: "c"}
"""
    events = tmp_path / "events.jsonl"
    stopped, asked = start(tmp_path, document, until_path=step, events_path=events)
    spent = last_run(stopped)["totals"]
    assert (spent["tokens_sent"], spent["effects_run"]) == (10 * len(asked), len(asked) - 1)
    ends = [json.loads(line) for line in events.read_text(encoding="utf-8").splitlines()]
    assert sum(line.get("tokens_sent", 0) for line in ends if line["ev"] == "end") == 10 * len(asked)


def test_a_question_that_is_interrupted_spends_nothing_of_the_last_one(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    document = """
effects:
  - type: if
    name: gate
    if: {mode: model, template: "MORE?"}
    then: [{type: prompt, name: b, template: "{{input.word}}"}]
"""
    first, asked = start(tmp_path, document, {"input": {"word": "FAIL"}})
    assert asked == ["?", "FAIL"]

    def interrupted(self: Replies, **_: Any) -> GenerateResult:
        raise KeyboardInterrupt

    monkeypatch.setattr(Replies, "generate", interrupted)
    again, _ = start(tmp_path, document, saved(first), resume=True)
    assert again.interrupted
    assert last_run(again)["totals"]["tokens_sent"] == 0


def test_the_document_without_the_steps_and_the_questions_that_are_reused() -> None:
    gate = {"type": "if", "if": {"mode": "decision"}, "then": ["a", "b"], "else": ["c"]}
    group = {"type": "dynamic", "effects": ["x", gate, "y"], "finally": ["clean"]}
    document = {"effects": ["before", group, "after"], "finally": ["last"]}
    into_the_gate = [{"at": 1}, {"at": 1}, {"branch": "then"}, {"at": 0, "done": True}]
    left_of_the_gate = {"type": "if", "then": ["b"]}
    left = {"type": "dynamic", "effects": [left_of_the_gate, "y"], "finally": ["clean"]}
    assert still_runs(document, into_the_gate) == {"effects": [left, "after"], "finally": ["last"]}
    in_a_tree = still_runs(document, [{"at": 1, "keep": [2]}])
    assert in_a_tree == {"effects": ["before", group], "finally": ["last"]}
