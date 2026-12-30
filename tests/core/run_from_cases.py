"""Documents for runs that start from a step of an earlier one, or end after a
step (#1106), and an adapter that answers them. ``test_run_from_step.py`` runs
them, and ``electricity/scripts/generate_rewind_corpus.py`` writes what
``core.rewind`` makes of their states.
"""

from __future__ import annotations

import json
from collections.abc import Iterator
from pathlib import Path
from typing import Any

from circuitry.adapters.base import GenerateResult
from circuitry.cli.runtime_shim import RunRequest, RunResult, run
from circuitry.core.saved_state import dumps_saved_state

CHAIN = """
effects:
  - {type: prompt, name: a, template: "a"}
  - {type: prompt, name: b, template: "b {{a.value}}"}
  - {type: prompt, name: c, template: "c {{b.value}}"}
"""
GROUP_AND_TREE = """
effects:
  - type: dynamic
    name: g
    effects:
      - {type: prompt, name: a, template: "a"}
      - {type: prompt, name: b, template: "b {{a.value}}"}
    finally:
      - {type: prompt, name: clean, template: "clean"}
  - type: dynamic
    name: t
    flow: tree
    effects:
      - {type: prompt, name: x, template: "x {{prime.g.b.value}}"}
      - {type: prompt, name: y, template: "y {{prime.g.b.value}}"}
      - type: if
        if: {mode: model, template: "yes?"}
        then:
          - {type: prompt, name: z, template: "z"}
          - {type: prompt, name: zz, template: "zz {{z.value}}"}
  - {type: prompt, name: d, template: "d {{prime.t.y.value}}"}
"""
IF = """
effects:
  - {type: prompt, name: a, template: "a"}
  - type: if
    name: gate
    if: {mode: model, template: "yes?"}
    then:
      - {type: prompt, name: b, template: "b {{a.value}}"}
      - type: if
        if: {mode: model, template: "no?"}
        then:
          - {type: prompt, name: c, template: "then"}
        else:
          - {type: prompt, name: c, template: "else {{b.value}}"}
          - {type: prompt, name: d, template: "d {{c.value}}"}
    else:
      - {type: prompt, name: b, template: "other"}
  - {type: prompt, name: e, template: "e {{prime.gate.b.value}}"}
"""
WHILE = """
effects:
  - {type: prompt, name: a, template: "a"}
  - type: loop
    name: fix
    max_iterations: 5
    while: {mode: model, template: "more {{review.value}} {{iter.count}} <3?"}
    collect: review
    body:
      - {type: prompt, name: patch, template: "patch {{iter.index}} {{prime.fix.prev.review.value}}"}
      - {type: prompt, name: review, template: "review {{patch.value}}"}
  - {type: prompt, name: z, template: "z {{prime.fix.last.review.value}}"}
"""
EACH = """
effects:
  - type: loop
    name: files
    max_iterations: 5
    each: {in: input.files, as: file}
    on_error: continue
    body:
      - {type: prompt, name: read, template: "read {{file}}"}
      - {type: prompt, name: check, template: "check {{read.value}}{{#prime.files.prev}}, after{{/prime.files.prev}}"}
  - {type: prompt, name: z, template: "z {{prime.files.last.check.value}}"}
"""
EACH_TREE = EACH.replace("    on_error: continue\n", "    flow: tree\n").replace(
    "{{#prime.files.prev}}, after{{/prime.files.prev}}", ""
)
FAILING_TREE = """
effects:
  - type: loop
    name: files
    flow: tree
    on_error: continue
    each: {in: input.files, as: file}
    body:
      - {type: prompt, name: a, template: "a {{file}}"}
      - {type: prompt, name: b, template: "{{#iter.index}}FAIL{{/iter.index}} {{file}}"}
  - {type: prompt, name: c, template: "c"}
"""
NESTED = """
effects:
  - type: loop
    name: files
    max_iterations: 5
    each: {in: input.files, as: file}
    body:
      - {type: prompt, name: read, template: "read {{file}}"}
      - type: loop
        name: tries
        max_iterations: 2
        while: {mode: cel, expr: "true"}
        body:
          - {type: prompt, name: try, template: "try {{file}} {{iter.index}} {{read.value}}"}
          - {type: prompt, name: judge, template: "judge {{try.value}}"}
      - {type: prompt, name: sum, template: "sum {{prime.files.tries.last.judge.value}}"}
  - {type: prompt, name: z, template: "z"}
"""
UNNAMED_LOOP = """
effects:
  - type: loop
    max_iterations: 5
    each: {in: input.files, as: file}
    body:
      - {type: prompt, name: read, template: "read {{file}}"}
      - {type: prompt, name: check, template: "check {{read.value}} {{iter.index}}"}
  - {type: prompt, name: z, template: "z {{check.value}}"}
"""
USE = """
runtime: {state: {record_children: true}}
effects:
  - {type: prompt, name: a, template: "a"}
  - type: use
    name: child
    inputs: {word: "{{a.value}}"}
    inline: |
      interface: {inputs: {word: {type: string}}, outputs: {out: prime.two.value}}
      effects:
        - {type: prompt, name: one, template: "one"}
        - type: if
          name: gate
          if: {mode: model, template: "yes?"}
          then:
            - {type: prompt, name: in, template: "in"}
        - {type: prompt, name: two, template: "two"}
  - {type: prompt, name: z, template: "z {{prime.child.value.out}}"}
"""
REFLECTOR = """
effects:
  - {type: prompt, name: a, template: "a"}
  - type: reflector
    name: plan
    max_iterations: 2
    plan_from_step: propose
    effects:
      - {type: prompt, name: look, template: "look"}
      - {type: prompt, name: propose, template: "PLAN"}
  - {type: prompt, name: z, template: "z"}
"""
#: Each planning runs in the same steps, and reads what the one before left there.
REFLECTOR_READS_ITS_LAST_PLAN = """
effects:
  - {type: prompt, name: a, template: "a"}
  - type: reflector
    name: plan
    prime_template: "Make it."
    max_iterations: 2
    plan_from_step: propose
    effects:
      - {type: prompt, name: look, template: "look after {{inner.look.value}}"}
      - {type: prompt, name: propose, template: "PLAN after {{{inner.propose.value}}}"}
  - {type: prompt, name: z, template: "{{input.end}} z"}
"""
#: Each pass plans in the same node, whose planner reads what became of the last
#: plan. The first one is refused.
REFLECTOR_IN_AN_UNNAMED_LOOP = """
effects:
  - type: loop
    max_iterations: 5
    each: {in: input.files, as: file}
    on_error: continue
    body:
      - type: reflector
        name: plan
        prime_template: "Make it."
        plan_from_step: propose
        max_effects: 2
        effects:
          - {type: prompt, name: look, template: "look {{file}}"}
          - type: prompt
            name: propose
            template: "{{^meta.iterations}}PLAN of three{{/meta.iterations}}{{#meta.iterations}}{{#error}}PLAN, it was refused{{/error}}{{/meta.iterations}}"
      - {type: prompt, name: check, template: "check {{prime.plan.generated.iter_0.p2.value}}"}
  - {type: prompt, name: z, template: "z"}
"""
#: Its first two plans are refused, and the planner is asked again.
REPAIRED_PLAN = """
effects:
  - {type: prompt, name: a, template: "a"}
  - type: reflector
    name: plan
    prime_template: "Make it."
    plan_from_step: propose
    max_effects: 2
    effects:
      - {type: prompt, name: look, template: "look {{prime.a.value}}"}
      - {type: prompt, name: propose, template: "PLAN at last"}
  - {type: prompt, name: z, template: "z {{prime.plan.generated.iter_0.p2.value}}"}
"""
#: The second pass plans what ``PLANS`` has for WHAT, which never runs. In its place in the
#: state is what the plan of the first pass left.
SECOND_PLAN = """
effects:
  - type: loop
    max_iterations: 2
    each: {in: input.files, as: file, truncate: true}
    on_error: continue
    body:
      - type: reflector
        name: plan
        prime_template: "Make it."
        plan_from_step: propose
        max_effects: 2
        max_repairs: 0
        effects:
          - {type: prompt, name: propose, template: "PLAN{{#meta.iterations}} WHAT{{/meta.iterations}}"}
  - {type: prompt, name: z, template: "z"}
"""
#: What the planner answers, and why no run can start in that plan.
PLANS = {
    "of three": (
        """effects:
  - {type: prompt, name: p1, template: 'p1'}
  - {type: prompt, name: p2, template: 'p2'}
  - {type: prompt, name: p3, template: 'p3'}
""",
        (
            "was refused and never ran: invalid_plan: generated plan has 3 top-level effects, "
            "exceeds max_effects (2)"
        ),
    ),
    "that says done": (
        "done: true\neffects: [{type: prompt, name: p9, template: p9}]",
        "said that it was done, and never ran",
    ),
    "with no steps": ("effects: []", "has no steps, and never ran"),
    "in prose": ("effects: [", "was refused and never ran: parse_failed: "),
    "with a tool": (
        "effects: [{type: prompt, name: p1, template: p1}, {type: tool, name: p2, provider: uuid}]",
        (
            "was refused and never ran: generated_exec_failed: use 'iter_0' -> inline: generated "
            "effect 'p2' uses tool provider 'uuid'"
        ),
    ),
}
#: The input of the next two documents: something in the pass for q fails.
ONE_FAILS = [{"name": "p", "mood": ""}, {"name": "q", "mood": "FAIL"}, {"name": "r", "mood": ""}]
#: The loop goes on after the pass for q has failed. A run that ends in the first pass
#: runs the others to their end.
FAILED_PASS = """
effects:
  - type: loop
    name: l
    flow: tree
    max_concurrency: 1
    on_error: continue
    each: {in: input.files, as: file}
    body:
      - {type: prompt, name: mail, template: "mail {{file.name}}"}
      - {type: prompt, name: x, template: "x {{file.name}} {{file.mood}}"}
  - {type: prompt, name: z, template: "z {{prime.l.last.x.value}}"}
"""
#: The child fails at its second step in the pass for q, which is the last one here.
FAILED_CHILD = """
effects:
  - type: loop
    max_iterations: 2
    each: {in: input.files, as: file, truncate: true}
    on_error: continue
    body:
      - {type: use, name: child, path: child.yml, inputs: {file: "{{file.name}}", mood: "{{file.mood}}"}}
  - {type: prompt, name: z, template: "z"}
"""
CHILD_THAT_FAILS = """
interface: {inputs: {file: {type: string}, mood: {type: string}}, outputs: {}}
effects:
  - {type: prompt, name: a, template: "a {{input.file}}"}
  - {type: prompt, name: b, template: "b {{a.value}} {{input.mood}}"}
"""
DOCUMENTS = {
    "chain": CHAIN,
    "group and tree": GROUP_AND_TREE,
    "if": IF,
    "while": WHILE,
    "each": EACH,
    "each, tree": EACH_TREE,
    "each, tree, with a failure": FAILING_TREE,
    "a loop in a loop": NESTED,
    "a loop without a name": UNNAMED_LOOP,
    "use": USE,
    "reflector": REFLECTOR,
    "reflector in a loop without a name": REFLECTOR_IN_AN_UNNAMED_LOOP,
    "a plan that was refused twice": REPAIRED_PLAN,
}
#: The steps in the state of a document where no run can start: the reflector has
#: planned once more since, and the state doesn't have what its planner read.
REFUSED = {
    "reflector": [
        "prime.plan.inner.look",
        "prime.plan.inner.propose",
        "prime.plan.generated.iter_0.p1",
        "prime.plan.generated.iter_0.p2",
    ],
}

#: A document, the step that a run ends after, and what it asks (``?`` is a
#: question). What is around the step fails, or is another kind of thing.
STOPS = {
    "a group passes the failure over, and a question comes next": (
        """
effects:
  - type: dynamic
    name: g
    on_error: continue
    effects: [{type: prompt, name: x, template: "FAIL x"}]
  - type: if
    if: {mode: model, template: "MORE?"}
    then: [{type: prompt, name: b, template: "b"}]
""",
        "prime.g.x",
        ["FAIL x"],
    ),
    "the question after the step fails, and a group passes that over": (
        """
effects:
  - type: dynamic
    name: g
    on_error: continue
    effects:
      - {type: prompt, name: x, template: "x"}
      - type: if
        if: {mode: model, template: "FAIL?"}
        then: [{type: prompt, name: b, template: "b"}]
  - {type: prompt, name: c, template: "c"}
""",
        "prime.g.x",
        ["x", "?"],
    ),
    "the while after the step fails, and a group passes that over": (
        """
effects:
  - type: dynamic
    name: g
    on_error: continue
    effects:
      - type: loop
        name: l
        max_iterations: 3
        min_iterations: 1
        while: {mode: model, template: "FAIL?"}
        body: [{type: prompt, name: x, template: "x"}]
  - {type: prompt, name: c, template: "c"}
""",
        "prime.g.l.iter_0.x",
        ["x", "?"],
    ),
    "a pass that failed at the step asks nothing": (
        """
effects:
  - type: loop
    name: l
    max_iterations: 3
    min_iterations: 1
    on_error: continue
    while: {mode: model, template: "MORE?"}
    body: [{type: prompt, name: x, template: "FAIL x"}]
  - {type: prompt, name: c, template: "c"}
""",
        "prime.l.iter_0.x",
        ["FAIL x"],
    ),
    "a cleanup with a group in it runs whole": (
        """
effects:
  - type: dynamic
    name: g
    on_error: continue
    effects: [{type: prompt, name: x, template: "FAIL x"}]
    finally:
      - type: dynamic
        name: tidy
        effects:
          - {type: prompt, name: one, template: "one"}
          - {type: prompt, name: two, template: "two"}
      - {type: prompt, name: three, template: "three"}
  - {type: prompt, name: c, template: "c"}
""",
        "prime.g.x",
        ["FAIL x", "one", "two", "three"],
    ),
    "a cleanup that fails after the step, and a group passes that over": (
        """
effects:
  - type: dynamic
    name: outer
    on_error: continue
    effects:
      - type: dynamic
        name: g
        effects: [{type: prompt, name: x, template: "x"}]
        finally: [{type: prompt, name: tidy, template: "FAIL tidy"}]
  - {type: prompt, name: c, template: "c"}
""",
        "prime.outer.g.x",
        ["x", "FAIL tidy"],
    ),
    "a use that tries again": (
        """
effects:
  - type: use
    name: child
    retries: {max_attempts: 2, backoff_ms: 0}
    on_error: continue
    inline: |
      interface: {inputs: {}, outputs: {out: prime.x.value}}
      effects:
        - {type: prompt, name: before, template: "before"}
        - {type: prompt, name: x, template: "FAIL x"}
  - {type: prompt, name: c, template: "c"}
""",
        "prime.child.x",
        ["before", "FAIL x", "before", "FAIL x"],
    ),
    "a report": (
        """
effects:
  - type: dynamic
    name: g
    effects:
      - {type: prompt, name: a, template: "a"}
      - {type: report, message: "without a name"}
      - {type: prompt, name: b, template: "b"}
      - {type: report, name: x, message: "here"}
      - {type: prompt, name: c, template: "c"}
""",
        "prime.g.x",
        ["a", "b"],
    ),
    "a group with a report without a name": (
        """
effects:
  - type: dynamic
    name: g
    effects:
      - {type: report, message: "without a name"}
      - {type: prompt, name: b, template: "b"}
  - {type: prompt, name: c, template: "c"}
""",
        "prime.g",
        ["b"],
    ),
}

#: A document, a step, and what fails (``FAIL`` in ``input.<name>``) in a first run,
#: and in one after it that ends after the step. That one makes everything after the
#: step that the first run left stale. It resumes the first one if that failed.
STALE = {
    "the steps after it": (
        """
effects:
  - {type: prompt, name: a, template: "a"}
  - {type: prompt, name: b, on_error: skip, template: "{{input.b}} b"}
  - {type: prompt, name: c, template: "c {{b.value}}"}
  - {type: prompt, name: d, template: "{{input.end}} d"}
""",
        "prime.b",
        ("b", "end"),
        (),
    ),
    "a named if, with a group and an if in it": (
        """
effects:
  - {type: prompt, name: b, on_error: skip, template: "{{input.b}} b"}
  - type: if
    name: gate
    if: {mode: model, template: "yes?"}
    then:
      - type: dynamic
        name: g
        effects: [{type: prompt, name: c, template: "c {{b.value}}"}]
      - type: if
        if: {mode: model, template: "yes?"}
        then: [{type: prompt, name: d, template: "d {{b.value}}"}]
      - {type: prompt, name: e, template: "{{input.end}} e"}
""",
        "prime.b",
        ("b", "end"),
        (),
    ),
    "an if without a name": (
        """
effects:
  - {type: prompt, name: b, on_error: skip, template: "{{input.b}} b"}
  - type: if
    if: {mode: model, template: "yes?"}
    then:
      - {type: prompt, name: c, template: "c {{b.value}}"}
      - {type: prompt, name: d, template: "{{input.end}} d"}
""",
        "prime.b",
        ("b", "end"),
        (),
    ),
    "a step in an if without a name": (
        """
effects:
  - type: if
    if: {mode: model, template: "yes?"}
    then:
      - {type: prompt, name: b, on_error: skip, template: "{{input.b}} b"}
      - {type: prompt, name: c, template: "c {{b.value}}"}
      - {type: prompt, name: d, template: "{{input.end}} d"}
""",
        "prime.b",
        ("b", "end"),
        (),
    ),
    "an if whose question fails after the step": (
        """
effects:
  - {type: prompt, name: b, on_error: skip, template: "{{input.b}} b"}
  - type: if
    name: gate
    on_error: skip
    if: {mode: model, template: "{{input.question}} yes?"}
    then: [{type: prompt, name: c, template: "c {{b.value}}"}]
  - {type: prompt, name: d, template: "{{input.end}} d"}
""",
        "prime.b",
        ("b", "end"),
        ("question",),
    ),
    "a while that fails after the step, and a group passes that over": (
        """
effects:
  - type: dynamic
    name: g
    on_error: continue
    effects:
      - type: loop
        name: l
        max_iterations: 3
        min_iterations: 1
        while: {mode: model, template: "{{input.question}} more {{iter.count}} <3?"}
        body: [{type: prompt, name: x, template: "x {{iter.index}}"}]
""",
        "prime.g.l.iter_0.x",
        (),
        ("question",),
    ),
    "a while that fails after the step, and ends the loop": (
        """
effects:
  - type: loop
    name: l
    on_error: break
    max_iterations: 3
    min_iterations: 1
    while: {mode: model, template: "{{input.question}} more {{iter.count}} <3?"}
    body: [{type: prompt, name: x, template: "x {{iter.index}}"}]
  - {type: prompt, name: c, template: "c"}
""",
        "prime.l.iter_0.x",
        (),
        ("question",),
    ),
}
#: Steps that share a name: which one a node is from can't be seen in it.
SHARED_NAMES = {
    "a step after the one that a run ends after": """
effects:
  - {type: prompt, name: s, template: "outer"}
  - type: if
    if: {mode: model, template: "yes?"}
    then:
      - {type: prompt, name: x, template: "x {{s.value}}"}
      - {type: prompt, name: y, template: "y {{s.value}}"}
      - {type: prompt, name: s, template: "inner {{y.value}}"}
  - {type: prompt, name: z, template: "z {{s.value}}"}
""",
    "a step in an if that is only asked": """
effects:
  - {type: prompt, name: s, template: "outer"}
  - {type: prompt, name: x, template: "x"}
  - type: if
    if: {mode: model, template: "yes?"}
    then: [{type: prompt, name: s, template: "inner {{x.value}}"}]
  - {type: prompt, name: z, template: "z {{s.value}}"}
""",
    "a step in an if before the one that a run ends after": """
effects:
  - type: if
    if: {mode: model, template: "yes?"}
    then: [{type: prompt, name: s, template: "inner"}]
  - {type: prompt, name: x, template: "x {{s.value}}"}
  - {type: prompt, name: y, template: "y {{s.value}}"}
  - {type: prompt, name: s, template: "outer {{x.value}}"}
  - {type: prompt, name: z, template: "z {{s.value}}"}
""",
    "a group in an if before the step that a run ends after": """
effects:
  - type: if
    if: {mode: model, template: "yes?"}
    then:
      - type: dynamic
        name: s
        effects: [{type: prompt, name: a, template: "inner"}]
  - {type: prompt, name: x, template: "x {{s.a.value}}"}
  - type: dynamic
    name: s
    effects:
      - {type: prompt, name: a, template: "outer {{x.value}}"}
      - {type: prompt, name: b, template: "b {{a.value}}"}
  - {type: prompt, name: z, template: "z {{prime.s.b.value}}"}
""",
    "a step in a branch that isn't taken": """
effects:
  - type: if
    if: {mode: cel, expr: "false"}
    then: [{type: prompt, name: s, template: "inner"}]
  - {type: prompt, name: x, template: "x"}
  - {type: prompt, name: s, template: "outer {{x.value}}"}
  - {type: prompt, name: z, template: "z {{s.value}}"}
""",
    "a step in a loop without a name, in a pass and in a branch": """
effects:
  - type: loop
    name: l
    max_iterations: 2
    each: {in: input.files, as: file, truncate: true}
    body:
      - type: loop
        max_iterations: 2
        while: {mode: cel, expr: "true"}
        body: [{type: prompt, name: s, template: "inner {{file}} {{iter.index}}"}]
      - {type: prompt, name: x, template: "x {{s.value}}"}
      - {type: prompt, name: s, template: "outer {{x.value}}"}
  - type: if
    name: gate
    if: {mode: cel, expr: "true"}
    then:
      - type: if
        if: {mode: cel, expr: "true"}
        then: [{type: prompt, name: s, template: "inner"}]
      - {type: prompt, name: x, template: "x {{s.value}}"}
      - {type: prompt, name: s, template: "outer {{x.value}}"}
  - {type: prompt, name: z, template: "z {{prime.gate.s.value}}"}
""",
}
#: Two steps with one name. A run that ends after ``y`` has only got to the first.
TWO_WITH_ONE_NAME = """
effects:
  - type: if
    if: {mode: cel, expr: "true"}
    then:
      - {type: prompt, name: s, template: "inner"}
      - {type: prompt, name: x, template: "x"}
  - {type: prompt, name: y, template: "y {{s.value}}"}
  - {type: prompt, name: s, template: "outer"}
  - {type: prompt, name: z, template: "z {{s.value}}"}
"""
#: A named loop begins again on the passes that it had in the pass before.
LOOP_IN_A_LOOP = """
effects:
  - type: loop
    max_iterations: 2
    each: {in: input.files, as: file, truncate: true}
    body:
      - type: loop
        name: l
        max_iterations: 2
        while: {mode: cel, expr: "true"}
        collect: x
        body:
          - {type: prompt, name: x, template: "x {{file}} {{iter.index}} {{x.value}}"}
          - {type: prompt, name: y, template: "y {{file}} {{iter.index}}"}
  - {type: prompt, name: z, template: "z {{prime.l.last.y.value}}"}
"""
#: Each pass writes over what the one before left, and reads it before.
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


def _with_a_step_that_fails(around: str, *, of_a_document: bool = False) -> str:
    """A document with ``STEPS`` where *around* has it: a loop without a name, a step whose name
    begins like that of the next one, that one, whose answer has to be a number, and one more."""
    loop = "{type: loop, each: {in: input.one, as: n}, body: [{type: prompt, name: q, template: q}]}"
    if of_a_document:  # It isn't given the input.
        loop = "{type: loop, max_iterations: 1, while: {mode: cel, expr: 'true'}, body: [{type: prompt, name: q, template: q}]}"
    steps = (
        f"[{loop}, {{type: prompt, name: stop_all, template: all}}, "
        "{type: prompt, name: stop, prompt_type: number, template: stop, "
        "retries: {max_attempts: 2, backoff_ms: 0}}, {type: prompt, name: z, template: z}]"
    )
    return "runtime: {state: {record_children: true}}\n" + around.replace("STEPS", steps)


_TWO_PASSES = "max_iterations: 2, each: {in: input.two, as: m}"
#: A document whose step ``stop`` has an answer that is no number in the first run, and one that
#: is in the run that goes on; where a run starts then, and the steps that it reuses.
FAILED_BEFORE = {
    "the root": (
        _with_a_step_that_fails("effects: STEPS"),
        "prime.stop",
        ["prime.q", "prime.stop_all"],
    ),
    "a group": (
        _with_a_step_that_fails("effects: [{type: dynamic, name: g, effects: STEPS}]"),
        "prime.g.stop",
        ["prime.g.q", "prime.g.stop_all"],
    ),
    "a pass of a loop with a name": (
        _with_a_step_that_fails(f"effects: [{{type: loop, name: l, {_TWO_PASSES}, body: STEPS}}]"),
        "prime.l.iter_0.stop",
        ["prime.l.iter_0.q", "prime.l.iter_0.stop_all"],
    ),
    "a pass of a loop without a name": (
        _with_a_step_that_fails("effects: [{type: loop, each: {in: input.one, as: m}, body: STEPS}]"),
        "prime.stop",
        ["prime.q", "prime.stop_all"],
    ),
    "a pass after another one": (
        _with_a_step_that_fails(f"effects: [{{type: loop, {_TWO_PASSES}, body: STEPS}}]"),
        "prime.stop",
        ["prime.q", "prime.stop_all"],
    ),
    "a branch of a tree": (
        _with_a_step_that_fails(
            "effects: [{type: dynamic, name: t, flow: tree, max_concurrency: 1, effects: "
            "[{type: dynamic, name: g, effects: STEPS}, {type: prompt, name: other, template: o}]}]"
        ),
        "prime.t.g.stop",
        ["prime.t.g.q", "prime.t.g.stop_all", "prime.t.other"],
    ),
    "an if": (
        _with_a_step_that_fails(
            "effects: [{type: if, name: f, if: {mode: cel, expr: 'true'}, then: STEPS}]"
        ),
        "prime.f.stop",
        ["prime.f.q", "prime.f.stop_all"],
    ),
    "an if without a name": (
        _with_a_step_that_fails("effects: [{type: if, if: {mode: cel, expr: 'true'}, then: STEPS}]"),
        "prime.stop",
        ["prime.q", "prime.stop_all"],
    ),
    "a used document": (
        _with_a_step_that_fails(
            """effects:
  - type: use
    name: u
    inline: |
      interface: {inputs: {}, outputs: {}}
      effects: STEPS
""",
            of_a_document=True,
        ),
        "prime.u.stop",
        ["prime.u.q", "prime.u.stop_all"],
    ),
}


def _entry(**change: Any) -> dict[str, Any]:
    return {"by": "0.body.0", "n": 5, **change}


#: ``meta.writes`` for ``REPAIR`` that no run has left.
BAD_WRITES: list[Any] = [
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


class Replies:
    """Answers by the text of the prompt, fails at a FAIL in it, and notes what it
    was asked."""

    name = "replies"

    def __init__(self) -> None:
        self.asked: list[str] = []

    def generate(self, *, prompt: str, **_: Any) -> GenerateResult:
        self.asked.append(prompt)
        if "FAIL" in prompt:
            raise RuntimeError("no reply")
        text = f"<{prompt}>"
        if "'yes' or 'no'" in prompt:
            text = "yes" if "yes?" in prompt else "no"
            for n in (0, 1, 2):
                if f" {n} <3?" in prompt:
                    text = "yes"
        elif plan := next((PLANS[what][0] for what in PLANS if f"PLAN {what}" in prompt), None):
            text = plan
        elif "PLAN at last" in prompt and "p3" not in prompt:
            text = PLANS["of three" if "uuid" in prompt else "with a tool"][0]
        elif "PLAN" in prompt:
            text = (
                "effects:\n"
                "  - {type: prompt, name: p1, template: 'p1'}\n"
                "  - {type: prompt, name: p2, template: 'p2'}\n"
            )
        return GenerateResult(text=text, raw={}, tokens_sent=10, tokens_received=1)


def start(
    tmp_path: Path, document: str, state: Any = None, adapter: Any = None, **how: Any
) -> tuple[RunResult, Replies]:
    path = tmp_path / "doc.yml"
    path.write_text(document, encoding="utf-8")
    adapter = adapter or Replies()
    result = run(
        RunRequest(
            orchestration_path=path,
            adapter=adapter,
            model_override="m",
            initial_state=json.loads(json.dumps(state or {"input": {"files": ["p", "q", "r"]}})),
            state_path=None,
            out_path=None,
            dry_run=False,
            validate_only=False,
            skip_preflight=True,
            **how,
        )
    )
    return result, adapter


def saved(result: RunResult) -> Any:
    return json.loads(dumps_saved_state(result.state, pretty=False))


def steps(node: Any, path: str = "prime") -> Iterator[str]:
    """The path of every prompt and tool in *node*, a saved ``prime``."""
    for key, value in node.items():
        if key in ("value", "meta", "last", "collected") or not isinstance(value, dict):
            continue
        meta = value.get("meta") or {}
        if "prompt_sent" in meta or "provider" in meta:
            yield f"{path}.{key}"
        else:
            yield from steps(value, f"{path}.{key}")


def marked(state: Any) -> Any:
    """*state* with ``STALE`` as the value of every prompt and tool in it."""
    state = json.loads(json.dumps(state))
    for path in steps(state["prime"]):
        node = state
        for part in path.split("."):
            node = node[part]
        node["value"] = "STALE"
    return state


def moods(*failing: str) -> Any:
    """A state with the inputs of a ``STALE`` document."""
    names = ("b", "question", "end")
    return {"input": {name: "FAIL" if name in failing else "good" for name in names}}
