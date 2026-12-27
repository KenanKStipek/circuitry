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
