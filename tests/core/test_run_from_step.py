"""A run that starts from a step of an earlier one, and one that ends after a
step (#1106).

The adapter answers by the text of the prompt alone, so a run from any step of
a finished run has to end in the state of that run, and to ask only what came
from the step on.
"""

from __future__ import annotations

import json
from collections.abc import Iterator
from pathlib import Path
from typing import Any

import pytest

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
    while: {mode: model, template: "more {{prime.fix.last.review.value}} {{iter.count}} <3?"}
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
DOCUMENTS = {
    "chain": CHAIN,
    "group and tree": GROUP_AND_TREE,
    "if": IF,
    "while": WHILE,
    "each": EACH,
    "each, tree": EACH_TREE,
    "a loop in a loop": NESTED,
    "a loop without a name": UNNAMED_LOOP,
    "use": USE,
    "reflector": REFLECTOR,
}


class Replies:
    """Answers by the text of the prompt, and notes what it was asked."""

    name = "replies"

    def __init__(self) -> None:
        self.asked: list[str] = []

    def generate(self, *, prompt: str, **_: Any) -> GenerateResult:
        self.asked.append(prompt)
        text = f"<{prompt}>"
        if "'yes' or 'no'" in prompt:
            text = "yes" if "yes?" in prompt else "no"
            for n in (0, 1, 2):
                if f" {n} <3?" in prompt:
                    text = "yes"
        elif "PLAN" in prompt:
            text = (
                "effects:\n"
                "  - {type: prompt, name: p1, template: 'p1'}\n"
                "  - {type: prompt, name: p2, template: 'p2'}\n"
            )
        return GenerateResult(text=text, raw={}, tokens_sent=10, tokens_received=1)


def start(tmp_path: Path, document: str, state: Any = None, **how: Any) -> tuple[RunResult, Replies]:
    path = tmp_path / "doc.yml"
    path.write_text(document, encoding="utf-8")
    adapter = Replies()
    result = run(
        RunRequest(
            orchestration_path=path,
            adapter=adapter,  # type: ignore[arg-type]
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


def settled(node: Any) -> Any:
    """*node* without what differs from run to run, or by what was asked."""
    if isinstance(node, dict):
        return {
            k: settled(v)
            for k, v in node.items()
            if not k.endswith("_at")
            and not k.startswith("tokens_")
            and k not in ("progress", "attempts", "cost_usd")
        }
    return [settled(v) for v in node] if isinstance(node, list) else node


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


def created(state: Any, path: str) -> str:
    node = state
    for part in path.split("."):
        node = node[part]
    return str(node["meta"]["created_at"])


@pytest.mark.parametrize("name", DOCUMENTS)
def test_a_run_from_any_step_ends_like_the_run_that_it_starts_from(
    tmp_path: Path, name: str
) -> None:
    document = DOCUMENTS[name]
    first, asked_first = start(tmp_path, document)
    assert first.ok, first.error
    state = saved(first)
    problems = []
    for path in steps(state["prime"]):
        if path.endswith(".clean"):
            continue
        again, asked = start(tmp_path, document, state, from_path=path)
        if not again.ok:
            problems.append((path, again.error))
            continue
        if settled(saved(again)["prime"]) != settled(state["prime"]):
            problems.append((path, "another state"))
        before = [p for p in steps(state["prime"]) if created(state, p) < created(state, path)]
        now = saved(again)
        problems.extend(
            (path, f"{p} ran again")
            for p in before
            if ".t." not in p and "files" not in p and created(now, p) != created(state, p)
        )
        if len(asked.asked) > len(asked_first.asked):
            problems.append((path, "asked more than the first run"))
    assert not problems, "\n".join(f"{path}: {what}" for path, what in problems)


@pytest.mark.parametrize("name", DOCUMENTS)
def test_a_run_up_to_any_step_and_resumed_ends_like_the_whole_run(
    tmp_path: Path, name: str
) -> None:
    document = DOCUMENTS[name]
    whole, _ = start(tmp_path, document)
    assert whole.ok, whole.error
    state = saved(whole)
    problems = []
    for path in steps(state["prime"]):
        if path.endswith(".clean"):
            continue
        part, _ = start(tmp_path, document, until_path=path)
        if not part.ok:
            problems.append((path, part.error))
            continue
        stopped = saved(part)
        if stopped["runtime"]["last_run"].get("stopped_after") != path:
            problems.append((path, "didn't stop"))
        if stopped["prime"]["meta"]["error"] or stopped["prime"]["meta"]["completed_at"]:
            problems.append((path, "prime isn't open"))
        rest, _ = start(tmp_path, document, stopped, resume=True)
        if settled(saved(rest)["prime"]) != settled(state["prime"]):
            problems.append((path, f"another state: {rest.error}"))
    assert not problems, "\n".join(f"{path}: {what}" for path, what in problems)
