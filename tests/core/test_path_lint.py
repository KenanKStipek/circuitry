"""``cof check`` names every path that reads nothing, and no other (#1095)."""

from __future__ import annotations

import copy
import json
import re
from collections.abc import Iterator
from pathlib import Path
from typing import Any

import pytest
import yaml
from state_path_documents import document

from circuitry.cli.runtime_shim import validate
from circuitry.core.compiler import compile_orchestration
from circuitry.core.dynamic import DynamicRuntime
from circuitry.core.lint import lint_orchestration
from circuitry.core.prompt_compose import RUNTIME_CONFIG_KEY
from circuitry.core.store import Store

ROOT = Path(__file__).resolve().parents[2]
DOCUMENTS = ROOT / "electricity/crates/electricity-compiler/tests/inspect/documents"
EVERY_KIND = DOCUMENTS / "state-paths.yml"
WHOLE_STEPS = DOCUMENTS / "whole-steps.yml"


class _NoAdapter:
    name = "none"

    def generate(self, **_: Any) -> Any:
        raise AssertionError("no prompt in these documents")


def _run(orch: dict[str, Any]) -> dict[str, Any]:
    store = Store({"input": {"items": ["1", "2"]}})
    definition = compile_orchestration(orch=copy.deepcopy(orch))
    DynamicRuntime(definition, adapter=_NoAdapter(), model="m").execute(store=store)
    return store.state["prime"]


def _warned(orch: dict[str, Any]) -> list[tuple[str, str]]:
    """Where, and the path that the warning names."""
    found = []
    for warning in lint_orchestration(orch):
        where, _, sentence = warning.partition(": '")
        found.append((where, sentence.split("'")[0]))
    return found


def _document(reader: str, *, where: str, flow: str = "chain") -> dict[str, Any]:
    """A group ``g`` with a step ``a``, a loop ``l`` with a step ``s`` and an
    ``if`` ``i`` with a step ``x``, and a step that reads *reader*."""
    look = {"type": "yield", "name": "look", "template": f"[{{{{{reader}}}}}]"}
    each = {"in": "input.items", "as": "item"}
    body = [{"type": "yield", "name": "s", "template": "S{{item}}"}]
    loop = {"type": "loop", "name": "l", "flow": flow, "each": each, "body": body}
    group = {"type": "dynamic", "name": "g", "effects": [{"type": "yield", "name": "a", "template": "A"}, loop]}
    then = [{"type": "yield", "name": "x", "template": "X"}]
    branch = {"type": "if", "name": "i", "if": {"mode": "cel", "expr": "true"}, "then": then}
    effects = [group, branch]
    {"loop": body, "group": group["effects"], "if": then, "after": effects}[where].append(look)
    return {"effects": effects}


def _looks(prime: dict[str, Any]) -> Iterator[str]:
    for name, node in prime.items():
        if name == "look":
            yield node["value"]
        elif isinstance(node, dict) and name not in ("value", "meta"):
            yield from _looks(node)


@pytest.mark.parametrize(
    ("where", "path", "named", "advice"),
    [
        ("after", "prime.g.l.s.value", "prime.g.l.s", "'prime.g.l.last.s.value' for the last pass"),
        ("after", "prime.g.l.prev.s.value", "prime.g.l.prev", "'prime.g.l.last.<step>.value'"),
        ("after", "prime.a.value", "prime.a", "From here it is 'prime.g.a'."),
        ("after", "prime.s.value", "prime.s", "From here it is 'prime.g.l.last.s'."),
        ("after", "prime.l.last.s.value", "prime.l", "From here it is 'prime.g.l'."),
        ("after", "prime.x.value", "prime.x", "From here it is 'prime.i.x'."),
        ("group", "prime.a.value", "prime.a", "From here it is 'prime.g.a'."),
        ("loop", "prime.a.value", "prime.a", "From here it is 'prime.g.a'."),
        ("loop", "prime.g.l.s.value", "prime.g.l.s", "'{{prime.s.value}}' for the current pass"),
        ("loop", "prime.l.s.value", "prime.l.s", "'{{prime.s.value}}' for the current pass"),
    ],
)
def test_a_path_that_reads_nothing_is_named(where: str, path: str, named: str, advice: str) -> None:
    orch = _document(path, where=where)
    (warning,) = lint_orchestration(orch)
    assert f"'{named}'" in warning
    assert advice in warning
    assert set(_looks(_run(orch))) == {"[]"}


@pytest.mark.parametrize(
    ("where", "path"),
    [
        ("after", "prime.g.a.value"),
        ("after", "prime.g.l.last.s.value"),
        ("after", "prime.g.l.iter_0.s.value"),
        ("after", "prime.i.x.value"),
        ("group", "prime.g.a.value"),
        ("group", "prime.g.l.last.s.value"),
        ("if", "prime.x.value"),
        ("if", "prime.i.x.value"),
        ("if", "prime.g.a.value"),
        ("loop", "prime.s.value"),
        ("loop", "prime.g.a.value"),
        ("loop", "prime.g.l.prev.s.value"),
        ("loop", "prime.l.prev.s.value"),
    ],
)
def test_a_path_that_reads_a_value_is_not(where: str, path: str) -> None:
    orch = _document(path, where=where)
    assert lint_orchestration(orch) == []
    assert any(look != "[]" for look in _looks(_run(orch)))


@pytest.mark.parametrize("name", ["iter_0", "last"])
def test_a_pass_of_the_loop_around_by_its_full_path(name: str) -> None:
    orch = _document(f"prime.g.l.{name}.s.value", where="loop")
    assert _warned(orch) == [("effects[0].effects[1].body[1]", f"prime.g.l.{name}")]


def test_the_pass_before_in_a_tree_loop() -> None:
    orch = _document("prime.g.l.prev.s.value", where="loop", flow="tree")
    (warning,) = lint_orchestration(orch)
    assert "'prime.g.l.prev' has no value in a loop with 'flow: tree'" in warning
    assert set(_looks(_run(orch))) == {"[]"}


def test_the_branches_of_a_tree() -> None:
    orch = yaml.safe_load(
        """
        effects:
          - type: dynamic
            name: t
            flow: tree
            max_concurrency: 1
            effects:
              - {type: yield, name: a, template: "A"}
              - type: dynamic
                name: b
                effects:
                  - {type: yield, name: c, template: "C"}
                  - {type: yield, name: look, template: "[{{prime.t.b.c.value}}{{prime.t.a.value}}]"}
          - {type: yield, name: look, template: "[{{prime.t.a.value}}]"}
        """
    )
    assert _warned(orch) == [("effects[0].effects[1].effects[1]", "prime.t.a")]
    assert list(_looks(_run(orch))) == ["[C]", "[A]"]


TREE = (
    "{type: dynamic, name: t, flow: tree, effects: [{type: yield, name: a, template: A},"
    " {type: yield, name: look, template: '[{{prime.OVER.a.value}}]'}]}"
)
IN = "in: input.items"


@pytest.mark.parametrize(
    ("around", "over", "reads"),
    [
        ("%s", "t", "[]"),
        (f"{{type: loop, each: {{{IN}}}, body: [%s]}}", "t", "[A]"),
        (f"{{type: loop, name: l, each: {{{IN}}}, body: [%s]}}", "t", "[]"),
        (f"{{type: loop, flow: tree, each: {{{IN}}}, body: [%s]}}", "t", "[]"),
        (
            f"{{type: loop, each: {{{IN}}}, body: [{{type: dynamic, name: g, effects: [%s]}}]}}",
            "g.t",
            "[A]",
        ),
        (
            f"{{type: loop, each: {{{IN}}}, body: [{{type: loop, name: l, each: {{{IN}}}, body: [%s]}}]}}",
            "t",
            "[A]",
        ),
        (
            f"{{type: loop, each: {{{IN}}}, body: [{{type: loop, flow: tree, each: {{{IN}}}, body: [%s]}}]}}",
            "t",
            "[]",
        ),
        (
            f"{{type: loop, each: {{{IN}}}, body: [{{type: dynamic, name: o, flow: tree, effects: [%s]}}]}}",
            "o.t",
            "[]",
        ),
    ],
)
def test_a_neighbor_that_a_loop_without_a_name_ran_before(
    around: str, over: str, reads: str
) -> None:
    """The warning says that the path reads the pass before exactly where the
    last pass does."""
    orch = {"effects": [yaml.safe_load(around % TREE.replace("OVER", over))]}
    (warning,) = lint_orchestration(orch)
    says = "reads the pass before here, and nothing in the first one"
    assert (says in warning) == (reads == "[A]")
    assert ("has no value here" in warning) == (reads == "[]")
    assert list(_looks(_run(orch)))[-1] == reads


def test_a_neighbor_in_the_pass_before_is_done() -> None:
    orch = yaml.safe_load(
        """
        effects:
          - type: loop
            name: l
            each: {in: input.items, as: item}
            body:
              - type: dynamic
                name: t
                flow: tree
                effects:
                  - {type: yield, name: a, template: "A{{item}}"}
                  - {type: yield, name: look, template: "[{{prime.l.prev.t.a.value}}]"}
        """
    )
    assert lint_orchestration(orch) == []
    assert _run(orch)["l"]["last"]["t"]["look"]["value"] == "[A1]"


def test_a_step_in_the_body_with_the_name_of_the_loop() -> None:
    orch = yaml.safe_load(
        """
        effects:
          - type: loop
            name: same
            each: {in: input.items, as: item}
            body:
              - {type: yield, name: a, template: "outer"}
              - type: dynamic
                name: same
                effects:
                  - {type: yield, name: a, template: "A{{item}}"}
              - {type: yield, name: look, template: "[{{prime.same.a.value}}]"}
        """
    )
    assert lint_orchestration(orch) == []
    assert _run(orch)["same"]["last"]["look"]["value"] == "[A2]"


def test_two_steps_of_one_name_get_no_warning() -> None:
    orch = _document("prime.a.value", where="after")
    orch["effects"].append({"type": "dynamic", "name": "h", "effects": [{"type": "yield", "name": "a", "template": "B"}]})
    assert lint_orchestration(orch) == []


def test_the_steps_of_an_inline_child_are_its_own() -> None:
    """Its tags that name one are left for it (#1096); what goes in isn't."""
    child = """
    effects:
      - {type: yield, name: a, template: "own"}
      - {type: yield, name: look, template: "{{prime.a.value}}"}
    """
    orch = _document("prime.g.a.value", where="after")
    use = {"type": "use", "name": "child", "inline": child}
    orch["effects"].append(use)
    assert lint_orchestration(orch) == []
    use["inputs"] = {"a": {"from": "prime.a.value"}}
    assert _warned(orch) == [("effects[3]", "prime.a")]


@pytest.mark.parametrize("flow", ["chain", "tree"])
def test_the_outputs_of_a_child_are_paths_of_the_child(flow: str) -> None:
    group = {
        "type": "dynamic",
        "name": "g",
        "effects": [{"type": "yield", "name": "summary", "template": "x"}],
    }
    outputs = {"s": "prime.summary.value", "t": {"path": "prime.title.value"}}
    use = {"type": "Use", "name": "u", "path": "child.yml", "outputs": outputs}
    title = {"type": "yield", "name": "title", "template": "x"}
    orch = {"flow": flow, "effects": [group, title, use]}
    assert lint_orchestration(orch) == []
    use["inputs"] = {"s": {"from": "prime.summary.value"}}
    assert [where for where, _ in _warned(orch)] == ["effects[2]"]


def test_every_kind_of_warning_at_once() -> None:
    """Both engines have this document among those they are compared with."""
    codes = {warning.code for warning in lint_orchestration(yaml.safe_load(EVERY_KIND.read_text()))}
    assert codes == {"loop-reference", "sibling-reference", "unknown-state-path"}


@pytest.mark.parametrize("seed", range(40))
def test_no_path_that_has_a_value_is_named(seed: int) -> None:
    """In random documents, whose readers know what they must get."""
    orch, expected = document(seed)
    names: dict[str, str] = {}

    def walk(effects: list[dict[str, Any]], path: str) -> None:
        for index, effect in enumerate(effects):
            names[f"{path}[{index}]"] = effect.get("name", "")
            for key in ("effects", "then", "body"):
                walk(effect.get(key, []), f"{path}[{index}].{key}")

    walk(orch["effects"], "effects")
    for where, path in _warned(orch):
        value = expected.get(names[where], {}).get("value")
        for line in value.split("\n") if isinstance(value, str) else ():
            read, _, got = line.partition("=")
            assert not (f"{read}.".startswith(f"{path}.") and got), (where, path, line)


@pytest.mark.parametrize(
    "document",
    [
        # No input is declared, so any can be meant.
        "effects: [{type: yield, name: a, template: '{{input.x}}'}]",
        # An item can have names of its own.
        ("interface: {inputs: {cases: {type: array}}}\n"
        "effects: [{type: yield, name: a, template: '{{#input.cases}}{{input.q}}{{state.q}}{{/input.cases}}'}]"),
        # What stands around a tag is no path, nor is a comment.
        "effects: [{type: yield, name: a, template: 'prime.x.value {{! {{prime.x.value}} }}'}]",
        # A quoted text and other delimiters.
        "effects: [{type: yield, name: a, template: '{{=<% %>=}}{{prime.x.value}}<%={{ }}=%>'}]",
        # A loop without a name has run the step before.
        ("effects: [{type: loop, each: {in: input.items}, body: ["
        "{type: yield, name: a, template: '{{prime.b.value}}'}, {type: yield, name: b, template: x}]}]"),
        # Names that a text brings.
        ("effects: [{type: use, name: u, inline: \"{{{input.plan}}}\\n  - {type: yield, name: c, "
        "template: '{{prime.b.value}}'}\"}]"),
        # A loop, a step or a prompt's own input can be called `state`.
        ("effects: [{type: loop, name: l, each: {in: input.items, as: state}, body: ["
        "{type: yield, name: a, template: '{{state.x}}'}]}]"),
        "effects: [{type: prompt, name: a, inputs: {state: {x: 1}}, template: '{{state.x}}'}]",
        ("effects: [{type: loop, name: l, each: {in: input.items, as: state}, body: ["
        "{type: yield, name: a, template: '{{state.input.x}}'}]}]"),
        # A parameter can be called `from`, and so can a key in one.
        ("interface: {inputs: {text: {type: string}}}\neffects: [{type: tool, name: d, provider: diff_patch, "
        "params: {from: input.txt, from_path: true, to: output.txt, to_path: true}}]"),
        ("interface: {inputs: {text: {type: string}}}\neffects: [{type: tool, name: a, provider: json, "
        "params: {mode: stringify, input: {mail: {from: input.txt, to: x}}}}]"),
        ("interface: {inputs: {text: {type: string}}}\neffects: [{type: use, name: u, path: ./child.yml, "
        "inputs: {from: input.txt, mail: {from: input.txt, to: x}, plan: {body: '{{input.txt}}'}}}]"),
        # Nor is the `default` of a reference rendered.
        ("interface: {inputs: {text: {type: string}}}\neffects: [{type: tool, name: a, provider: json, "
        "params: {mode: stringify, input: {from: input.text, default: '{{input.txt}}'}}}]"),
        # The run has its own `meta` before its first step.
        "effects: [{type: yield, name: a, template: '{{prime.meta.model}} {{prime.meta.created_at}}'}]",
        # What the run before wrote is still there.
        ("runtime: {persistence: {enabled: true, backend: sqlite}}\n"
        "effects: [{type: yield, name: a, template: '{{prime.b.value}}'}, {type: yield, name: b, template: x}]"),
        # The compiler refuses this one.
        "effects: [{type: tool, name: a, provider: json, params: {input: {from: state.input.x}}}]",
        # The expression of `cel` isn't rendered.
        "effects: [{type: tool, name: a, provider: cel, params: {expr: \"'{{state.input.x}}'\"}}]",
    ],
)
def test_what_can_have_a_value_gets_no_warning(document: str) -> None:
    assert lint_orchestration(yaml.safe_load(document)) == []


def test_each_name_is_said_once_for_a_step() -> None:
    text = "{{prime.nope.value}} {{prime.nope.meta.error}}"
    orch = {"effects": [{"type": "yield", "name": "a", "template": text}]}
    assert lint_orchestration(orch) == [
        "effects[0]: 'prime.nope' has no value — no step has this name."
    ]


def _whole_step_readers(orch: dict[str, Any]) -> set[str]:
    """The names of the steps that ``cof check`` says take a whole step."""
    return {_at(orch, warning.path)["name"] for warning in _whole_steps(orch)}


def _whole_steps(orch: dict[str, Any]) -> list[Any]:
    return [warning for warning in lint_orchestration(orch) if warning.code == "whole-step"]


def _at(orch: dict[str, Any], path: str) -> dict[str, Any]:
    node: Any = orch
    for name, index in re.findall(r"(\w+)\[(\d+)\]", path):
        node = node[name][int(index)]
    return node


def _values(prime: dict[str, Any]) -> Iterator[tuple[str, str]]:
    for name, node in prime.items():
        if isinstance(node, dict) and name not in ("value", "meta"):
            if isinstance(node.get("value"), str):
                yield name, node["value"]
            yield from _values(node)


def test_a_whole_step_in_a_text_is_named_exactly_where_it_is_one() -> None:
    orch = yaml.safe_load(WHOLE_STEPS.read_text())
    values = list(_values(_run(orch)))
    whole = {name for name, value in values if '"meta"' in value}
    names = {name for name, _ in values}
    assert whole == {name for name in names if name.startswith("w_")}
    assert _whole_step_readers(orch) == whole


def test_a_whole_step_is_right_as_a_value_of_json_and_wrong_in_its_quotes() -> None:
    orch = yaml.safe_load((DOCUMENTS / "whole-steps-in-json.yml").read_text())
    names = [effect["name"] for effect in orch["effects"]]
    warnings = _whole_steps(orch)
    steps = [_at(orch, warning.path)["name"] for warning in warnings if "[" in warning.path]
    assert steps == [name for name in names if name.startswith("w_")]
    assert [warning.path for warning in warnings if "[" not in warning.path] == ["prompts.as_words"]
    # The fix is for the tag in quotes, and not for the same one beside it.
    (fix,) = [w.fix for w in warnings if _at(orch, w.path).get("name") == "w_quotes_once"]
    text = next(effect for effect in orch["effects"] if effect["name"] == "w_quotes_once")["template"]
    assert text[: fix.start] == '{"a": {{{prime.draft}}}, "b": "On {{{'


def test_a_whole_step_in_json_is_there_with_its_value_and_its_times() -> None:
    orch = yaml.safe_load(
        """
        effects:
          - {type: yield, name: intent, template: 'Say "hi"'}
          - {type: yield, name: made, template: '{"intent": {{{prime.intent}}}}'}
          - {type: tool, name: bundle, provider: json, params: {mode: stringify},
             params_json: '{"input": {"intent": {{{prime.intent}}}}}'}
        """
    )
    prime = _run(orch)
    for name in ("made", "bundle"):
        intent = json.loads(prime[name]["value"])["intent"]
        assert intent["value"] == 'Say "hi"' and "created_at" in intent["meta"]
    assert lint_orchestration(orch) == []


def test_a_whole_step_says_what_to_write_instead() -> None:
    orch = yaml.safe_load(
        """
        effects:
          - {type: yield, name: draft, template: "Hello"}
          - {type: tool, name: count, provider: json, params: {mode: parse, input: "{}"}}
          - {type: yield, name: post, template: "Post: {{draft}}, {{{ prime.count }}} {{draft}}"}
        """
    )
    assert lint_orchestration(orch) == [
        "effects[2]: `{{draft}}` is the whole step, with its times and cost. Its text is `{{draft.value}}`.",
        "effects[2]: `{{{prime.count}}}` is the whole step, with its times and cost. Its value is `{{{prime.count.value}}}`.",
    ]


WHOLE = "'{{prime.draft}}'"


@pytest.mark.parametrize(
    ("step", "at"),
    [
        (f"{{type: prompt, template: {WHOLE}}}", "template"),
        (f"{{type: prompt, messages: [{{role: user, content: {WHOLE}}}]}}", "messages[0].content"),
        (f"{{type: prompt, template: x, assets: [{{kind: image, ref: {WHOLE}}}]}}", "assets[0].ref"),
        (f"{{type: prompt, template: x, split: {{merge: {{template: {WHOLE}}}}}}}", "split.merge.template"),
        (f"{{type: tool, provider: json, params: {{input: x}}, expect: {{mode: model, template: {WHOLE}}}}}", "expect.template"),
        (f"{{type: yield, template: x, label: {WHOLE}}}", "label"),
        (f"{{type: tool, provider: shell, params: {{command: echo, args: [{WHOLE}]}}}}", "params.args[0]"),
        (f"{{type: tool, provider: json, params_json: {WHOLE}}}", "params_json"),
        (f"{{type: use, path: child.yml, inputs: {{x: {WHOLE}}}}}", "inputs.x"),
        (f"{{type: use, inline: 'effects: [{{type: yield, name: a, template: {WHOLE.strip(chr(39))}}}]'}}", "inline"),
        (f"{{type: report, message: {WHOLE}}}", "message"),
        (f"{{type: report, message: x, data: {{a: [{WHOLE}]}}}}", "data.a[0]"),
        (f"{{type: if, if: {{mode: model, template: {WHOLE}}}, then: []}}", "if.template"),
        (f"{{type: loop, while: {{mode: model, template: {WHOLE}}}, body: []}}", "while.template"),
    ],
)
def test_a_whole_step_in_each_field_that_takes_a_template(step: str, at: str) -> None:
    draft = {"type": "yield", "name": "draft", "template": "Hello"}
    (warning,) = lint_orchestration({"effects": [draft, {"name": "reads", **yaml.safe_load(step)}]})
    assert (warning.code, warning.path, warning.at) == ("whole-step", "effects[1]", at)
    assert warning.fix.text == "prime.draft.value"


@pytest.mark.parametrize(
    "document",
    [
        # The name is an input, too, or one of the prompt's own.
        ("interface: {inputs: {draft: {type: string}}}\n"
        "effects: [{type: yield, name: draft, template: x}, {type: yield, name: a, template: '{{draft}}'}]"),
        ("effects: [{type: yield, name: draft, template: x}, "
        "{type: prompt, name: a, inputs: {draft: x}, template: '{{draft}}'}]"),
        # An entry of the section around can have it.
        ("effects: [{type: yield, name: draft, template: x}, "
        "{type: yield, name: a, template: '{{#input.rows}}{{draft}}{{/input.rows}}'}]"),
        # A reference can mean the whole step, and an expression isn't a text.
        ("effects: [{type: yield, name: draft, template: x}, {type: tool, name: a, provider: json, "
        "params: {mode: stringify, input: {from: prime.draft}}}, "
        "{type: if, if: {mode: cel, expr: 'has(state.prime.draft)'}, then: []}]"),
        # What has its steps and no value of its own.
        ("effects: [{type: dynamic, name: g, effects: [{type: yield, name: x, template: x}]}, "
        "{type: loop, name: l, each: {in: input.rows}, body: [{type: yield, name: y, template: x}]}, "
        "{type: use, name: u, path: child.yml}, "
        "{type: yield, name: a, template: '{{prime.g}} {{l}} {{l.last}} {{l.collected}} {{prime.u}}'}]"),
        # The names of an `inline:` child are its own.
        ("effects: [{type: yield, name: draft, template: x}, {type: use, name: u, inline: "
        "\"effects: [{type: yield, name: draft, template: y}, {type: yield, name: b, template: '{{prime.draft}} {{draft}}'}]\"}]"),
        # Nothing tells what steps a text brings into one.
        ("effects: [{type: yield, name: draft, template: x}, {type: use, name: u, inline: "
        "\"{{{input.steps}}}\\n  - {type: yield, name: b, template: '{{prime.draft}}'}\"}]"),
        # The steps of a reflector read its own node.
        ("effects: [{type: yield, name: draft, template: x}, {type: reflector, name: r, "
        "prime_template: '{{draft}}', effects: [{type: prompt, name: plan, template: '{{draft}}'}]}]"),
        # `parts` are the answers there, and not the step.
        ("effects: [{type: yield, name: parts, template: x}, {type: prompt, name: a, prompt_type: json, "
        "template: x, split: {merge: {template: '{{parts}} {{#parts}}{{.}}{{/parts}}'}}}]"),
        # A declared prompt reads what is around the place that it goes into.
        ("prompts: {line: '- {{title}}'}\neffects: [{type: yield, name: title, template: Report}, "
        "{type: yield, name: list, template: '{{#input.items}}{{> line}}{{/input.items}}'}]"),
        ("prompts: {ask: '{{item}} {{given}}'}\neffects: [{type: yield, name: item, template: x}, "
        "{type: yield, name: given, template: x}, {type: loop, name: l, each: {in: input.rows}, body: "
        "[{type: prompt, name: p, inputs: {given: x}, template: '{{> ask}}'}]}]"),
    ],
)
def test_what_is_no_whole_step_or_need_not_be_one(document: str) -> None:
    assert _whole_steps(yaml.safe_load(document)) == []


def test_a_short_name_in_a_declared_prompt_can_be_a_key_of_the_section_around_it(tmp_path: Path) -> None:
    (tmp_path / "line.md").write_text("- {{title}}", encoding="utf-8")
    text = """
prompts: {line: %s}
effects:
  - {type: yield, name: title, template: "Report"}
  - {type: yield, name: list, template: "{{#input.items}}{{> line}}{{/input.items}}"}
"""
    store = Store({"input": {"items": [{"title": "one"}, {"title": "two"}]}})
    definition = compile_orchestration(orch=yaml.safe_load(text % "'- {{title}}'"))
    prompts = {RUNTIME_CONFIG_KEY: {"line": "- {{title}}"}}
    DynamicRuntime(
        definition, adapter=_NoAdapter(), model="m", runtime_config=prompts
    ).execute(store=store)
    assert store.state["prime"]["list"]["value"] == "- one- two"
    for number, line in enumerate(("'- {{title}}'", "{file: line.md}")):
        path = tmp_path / f"{number}.yml"
        path.write_text(text % line, encoding="utf-8")
        report = validate(path, skip_preflight=True)
        assert report["ok"] and report["problems"] == []


def test_a_whole_step_in_a_declared_prompt_and_in_the_file_of_one(tmp_path: Path) -> None:
    (tmp_path / "ask.md").write_text("About {{prime.draft}}\n", encoding="utf-8")
    path = tmp_path / "doc.yml"
    path.write_text(
        """
prompts: {intro: "On {{prime.draft}}", filed: {file: ask.md}}
effects:
  - {type: yield, name: draft, template: "Hello"}
  - {type: yield, name: a, template: {file: ask.md}}
  - {type: prompt, name: b, messages: [{role: user, content: {file: ask.md}}]}
  - {type: yield, name: c, template: "{{> intro}} {{> filed}}"}
""",
        encoding="utf-8",
    )
    report = validate(path, skip_preflight=True)
    says = "is the whole step, with its times and cost. Its text is"
    in_file = f"`{{{{prime.draft}}}}` in 'ask.md' {says} `{{{{prime.draft.value}}}}`."
    assert [(p["document_path"], p["message"], p["fix"] and p["fix"]["text"]) for p in report["problems"]] == [
        ("prompts.intro", f"prompts.intro: `{{{{prime.draft}}}}` {says} `{{{{prime.draft.value}}}}`.", "prime.draft.value"),
        ("effects[1].template", f"effects[1]: {in_file}", None),
        ("effects[2].messages[0].content", f"effects[2]: {in_file}", None),
        ("prompts.filed", f"prompts.filed: {in_file}", None),
    ]
