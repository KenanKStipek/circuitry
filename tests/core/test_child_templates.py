"""The steps of a plan or an ``inline:`` child read each other in templates (#1096)."""

from __future__ import annotations

import hashlib
import json
import logging
from typing import Any

import pytest
import yaml
from chevron import tokenizer
from value_text_documents import SECRET, value_text_document

from circuitry.core.child_templates import render_child_document
from circuitry.core.compiler import compile_orchestration
from circuitry.core.dynamic import DynamicRuntime
from circuitry.core.store import Store


class _NoAdapter:
    name = "none"

    def generate(self, **_: Any) -> Any:
        raise AssertionError("no prompt in these documents")


def _run(effects: list[dict[str, Any]], **inputs: Any) -> dict[str, Any]:
    store = Store({"input": inputs})
    definition = compile_orchestration(orch={"effects": effects})
    DynamicRuntime(definition, adapter=_NoAdapter(), model="m").execute(store=store)
    return store.state["prime"]


def _step(name: str, template: str) -> dict[str, Any]:
    return {"type": "yield", "name": name, "template": template}


def _child(inline: str, *names: str, before: tuple[dict[str, Any], ...] = (), **inputs: Any) -> Any:
    """What the steps *names* of an ``inline:`` child wrote."""
    outputs = {name: {"path": f"prime.{name}.value"} for name in names}
    use = {
        "type": "use",
        "name": "u",
        "inline": inline,
        "outputs": outputs,
        "allow_tools": ["json", "cel", "diff_patch"],
    }
    value = _run([*before, use], **inputs)["u"]["value"]
    return value[names[0]] if len(names) == 1 else value


def _plan(plan: dict[str, Any], prime: dict[str, Any], **around: Any) -> tuple[Any, list[str]]:
    clashes: list[str] = []
    ctx = {"prime": prime, "input": {}, **around}
    rendered = render_child_document(
        plan, ctx, declared={}, known_effect_names=frozenset(), clashes=clashes
    )
    return rendered, clashes


A = "- {type: yield, name: a, template: A}"


@pytest.mark.parametrize(
    ("template", "expected"),
    [
        ("{{prime.a.value}}", "A"),
        ("{{{prime.a.value}}}{{& prime.a.value }}{{ a.value }}", "AAA"),
        ("{{prime.a.value}} {{prime.around.value}}", "A O"),
        ("{{#prime.a}}{{value}}{{prime.around.value}}{{/prime.a}}", "AO"),
        ("{{^prime.a.value}}no{{/prime.a.value}}{{^prime.b.value}}yes{{/prime.b.value}}", "yes"),
        ("{{#input.list}}{{.}}{{prime.a.value}}{{a.value}} {{/input.list}}", "1AA 2AA "),
        ("{{#input.list}}{{#prime.a}}{{value}}{{/prime.a}}{{/input.list}}", "AA"),
        ("{{> a}} {{> around}}", "A O"),
        ("{{=<% %>=}}<%prime.a.value%> <%prime.around.value%><%={{ }}=%>", "A O"),
    ],
)
def test_a_tag_that_names_a_step_of_the_child_waits_for_it(template: str, expected: str) -> None:
    inline = f"effects:\n  {A}\n  - {{type: yield, name: b, template: '{template}'}}"
    assert _child(inline, "b", before=(_step("around", "O"),), list=[1, 2]) == expected


def test_lines_with_only_a_section_go_as_in_any_template() -> None:
    inline = f"""
effects:
  {A}
  - type: yield
    name: b
    template: |
      one
      {{{{#prime.a}}}}
        two {{{{value}}}}
      {{{{/prime.a}}}}

      three
"""
    assert _child(inline, "b") == "one\n  two A\n\nthree"


def test_groups_loops_and_branches_of_the_child() -> None:
    inline = """
effects:
  - type: dynamic
    name: g
    effects:
      - {type: yield, name: c, template: "C"}
      - {type: yield, name: d, template: "{{c.value}}{{prime.g.c.value}}"}
  - type: loop
    name: l
    each: {in: input.list, as: it}
    body:
      - {type: yield, name: x, template: "{{it}}{{iter.index}}"}
      - {type: yield, name: y, template: "{{prime.l.prev.x.value}}-{{x.value}}"}
  - {type: yield, name: end, template: "{{prime.g.d.value}} {{prime.l.last.y.value}}"}
"""
    use = {
        "type": "use",
        "name": "u",
        "inline": inline,
        "inputs": {"list": {"from": "input.list"}},
        "outputs": {"end": "prime.end.value"},
    }
    assert _run([use], list=["a", "b"])["u"]["value"]["end"] == "CC a0-b1"


def test_the_childs_own_step_counts_and_a_warning_says_so(
    caplog: pytest.LogCaptureFixture,
) -> None:
    inline = f"effects:\n  {A}\n  - {{type: yield, name: b, template: '{{{{prime.a.value}}}}'}}"
    with caplog.at_level(logging.WARNING):
        assert _child(inline, "b", before=(_step("a", "around"),)) == "A"
    assert "{{prime.a.value}} names a step of the child and one of the document" in caplog.text


def test_a_step_in_a_group_of_the_child_does_not_take_a_name_around_it() -> None:
    inline = """
effects:
  - {type: dynamic, name: g, effects: [{type: yield, name: a, template: "inner"}]}
  - {type: yield, name: b, template: "{{prime.a.value}} {{prime.g.a.value}}"}
"""
    assert _child(inline, "b", before=(_step("a", "around"),)) == "around inner"


#: A text that would read the child's steps if it were rendered once more.
EVIL = "{{prime.a.value}}{{{a.value}}}{{> a}}{{#prime.a}}x{{/prime.a}}{{=<% %>=}}<%prime.a.value%>"


@pytest.mark.parametrize(
    "field",
    [
        "template: '{{{input.evil}}}'",
        "template: '{{input.evil}}'",
        "template: {{{input.evil}}}",
        "template: '{{#input.evil}}{{{.}}}{{/input.evil}}'",
        "template: '{{{input.open}}}{{{input.rest}}}'",
        "template: '{{> evil}}'",
    ],
)
def test_a_value_is_never_a_tag_of_the_child(field: str) -> None:
    inline = f"effects:\n  {A}\n  - type: yield\n    name: b\n    {field}"
    around = (_step("evil", "{{{input.evil}}}"),)
    read = _child(inline, "b", before=around, evil=EVIL, open=EVIL[:1], rest=EVIL[1:])
    assert read.replace("&gt;", ">").replace("&lt;", "<") == EVIL


#: `{{` as only YAML reads it, in double quotes.
SPELLED = [
    r"\x7b\x7b",
    r"\x7B{",
    r"{\u007b",
    r"\U0000007b\x7b",
    "{\\\n" + 40 * " " + "{",
]


@pytest.mark.parametrize("braces", SPELLED)
@pytest.mark.parametrize(
    "template",
    [
        '"{{input.text}}"',
        '"{{{input.text}}}"',
        '"{{{input.text}}}{{prime.k.value}}"',
        '"{{{input.text}}} {{{input.text}}}"',
        "{{{input.quoted}}}",
        '"{{=<% %>=}}<%& input.text%><%={{ }}=%>"',
    ],
)
def test_a_value_is_text_whatever_yaml_makes_of_it(template: str, braces: str) -> None:
    """Also one `inline:` deeper, where the same text is read once more."""
    text = f"{braces}prime.a.value}}}}"
    inner = f"""effects:
  {A}
  - {{type: yield, name: k, template: "k"}}
  - type: yield
    name: b
    template: {template}"""
    outer = f"""
effects:
  - type: use
    name: v
    inline: |
      {inner.replace(chr(10), chr(10) + 6 * " ")}
    outputs: {{b: prime.b.value}}
  - {{type: yield, name: b, template: "{{{{{{prime.v.value.b}}}}}}"}}
"""
    for inline in (inner, outer):
        read = _child(inline, "b", text=text, quoted=f'"{text}"')
        assert "A" not in read
        assert "{{prime.a.value}}" in read


@pytest.mark.parametrize("brace", ["{", r"\x7b", r"\u007b", r"\U0000007b"])
def test_a_brace_of_a_value_before_a_tag_of_the_child(brace: str) -> None:
    template = '"{{{input.brace}}}{{prime.a.value}}"'
    inline = f"effects:\n  {A}\n  - {{type: yield, name: b, template: {template}}}"
    assert _child(inline, "b", brace=brace) == "{A"


def test_what_an_author_writes_as_an_escape_is_text_too() -> None:
    inline = f'effects:\n  {A}\n  - {{type: yield, name: b, template: "\\x7b\\x7bprime.a.value}}}} {{{{a.value}}}}"}}'
    assert _child(inline, "b") == "{{prime.a.value}} A"


def test_a_value_that_yaml_reads_as_a_tag_in_a_plan() -> None:
    """A plan is no text any more, but an `inline:` in it is."""
    inner = 'effects: [{type: yield, name: a, template: A}, {type: yield, name: b, template: "{{{prime.v.value}}}"}]'
    use = {"type": "use", "name": "u", "inline": inner, "outputs": {"b": "prime.b.value"}}
    rendered, _ = _plan({"effects": [use]}, {"v": {"value": r"\x7b\x7ba.value}} {{a.value}}"}})
    assert _run(rendered["effects"])["u"]["value"]["b"] == "{{a.value}} {{a.value}}"


@pytest.mark.parametrize("brace", [r"\\u007b", "{"])
def test_what_params_json_gives_is_not_rendered_once_more(brace: str) -> None:
    """JSON reads the escape as a brace, after the last rendering."""
    inline = f"""
effects:
  {A}
  - type: tool
    name: b
    provider: json
    params: {{mode: stringify}}
    params_json: '{{"input": "{{{{{{input.text}}}}}} {{{{prime.a.value}}}}"}}'
"""
    text = brace.replace("\\\\", "\\") * 2 + "prime.a.value}}"
    assert json.loads(_child(inline, "b", text=text)) == "{{prime.a.value}} A"


@pytest.mark.parametrize("seed", range(40))
def test_no_value_reads_the_child_in_a_random_document(seed: int) -> None:
    document = value_text_document(seed)
    inputs = {name: one["default"] for name, one in document["interface"]["inputs"].items()}
    prime = _run(document["effects"], **inputs)
    read = json.dumps([prime[effect["name"]]["value"] for effect in document["effects"]])
    assert "prime.a" in read or "a.value" in read or "> a" in read or "gt; a" in read
    assert SECRET not in read
    assert "<0%" not in read


@pytest.mark.parametrize("tag", ["{{#a}}", "{{=<% %>=}}", "{{prime.a.value}}", "{{{", "<0%{{"])
def test_the_length_of_a_value_adds_no_tags(tag: str) -> None:
    """chevron copies the rest of a template at each tag in it."""
    template = "{{{prime.v.value}}} {{prime.a.value}} {{{prime.v.value}}}{{prime.v.value}}"
    plan = {"effects": [_step("a", "A"), _step("b", template)]}
    counts = set()
    for times in (1, 1000):
        rendered, _ = _plan(plan, {"v": {"value": tag * times + "x"}})
        tokens = tokenizer.tokenize(rendered["effects"][1]["template"])
        counts.add(sum(kind != "literal" for kind, _ in tokens))
    assert counts == {5}


def test_a_value_before_a_kept_tag_does_not_change_it() -> None:
    inline = (
        f"effects:\n  {A}\n"
        "  - {type: yield, name: b, template: '{{{input.brace}}}{{prime.a.value}}'}"
    )
    assert _child(inline, "b", brace="{") == "{A"


def test_a_value_that_names_a_mark_stays_a_value() -> None:
    inline = (
        f"effects:\n  {A}\n"
        '  - {type: yield, name: b, template: "{{{input.evil}}}{{prime.a.value}}"}'
    )
    assert _child(inline, "b", evil="\\ue0020\\ue002") == "0A"
    assert _child(inline, "b", evil="0") == "0A"


def test_a_value_is_quoted_only_where_it_is_rendered_again() -> None:
    plan = {
        "effects": [
            _step("a", "A"),
            {"type": "tool", "name": "t", "provider": "cel", "params": {"expr": "{{{prime.v.value}}}"}},
            {"type": "if", "name": "i", "if": {"mode": "cel", "expr": "{{{prime.v.value}}}"}},
            {"type": "prompt", "name": "p", "template": "x", "split": {"merge": {"template": "{{{prime.v.value}}}"}}},
        ]
    }
    rendered, _ = _plan(plan, {"v": {"value": "{{x}}"}})
    assert rendered["effects"][1]["params"]["expr"] == "{{x}}"
    assert rendered["effects"][2]["if"]["expr"] == "{{x}}"
    assert rendered["effects"][3]["split"]["merge"]["template"] == "{{=<0% %0>=}}{{<0%={{ }}=%0>x}}"


def test_a_value_is_as_it_is_where_nothing_is_rendered() -> None:
    plan = {
        "effects": [
            {
                "type": "prompt",
                "name": "p",
                "template": "x",
                "params": {"stop": ["{{{prime.v.value}}}"]},
                "split": {"separator": "{{{prime.v.value}}}"},
            },
        ]
    }
    rendered, _ = _plan(plan, {"v": {"value": "{{x}}"}})
    assert rendered["effects"][0]["params"] == {"stop": ["{{x}}"]}
    assert rendered["effects"][0]["split"] == {"separator": "{{x}}"}


@pytest.mark.parametrize(
    ("kind", "field", "is_quoted"),
    [
        ({"type": "{{{prime.kind.value}}}"}, "inputs", True),
        ({"type": "tool", "provider": "{{{prime.name.value}}}"}, "params", False),
    ],
)
def test_a_step_of_a_plan_is_what_its_type_and_provider_render_to(
    kind: dict[str, str], field: str, is_quoted: bool
) -> None:
    plan = {"effects": [{**kind, "name": "s", field: {"x": "{{{prime.v.value}}}"}}]}
    prime = {"v": {"value": "{{x}}"}, "kind": {"value": "use"}, "name": {"value": "cel"}}
    rendered, _ = _plan(plan, prime)
    assert rendered["effects"][0][field]["x"].startswith("{{=<0% ") == is_quoted


#: From an issue about a workflow of GitHub Actions.
WORKFLOW = "on ${{ github.ref }} it runs ${{ matrix.os }}"


@pytest.mark.parametrize("text", [WORKFLOW, "{{prime.a.value}}", r"\x7b\x7bprime.a.value}}"])
def test_a_value_in_a_prompt_that_the_child_declares_is_text(text: str) -> None:
    """The steps that a value brings can use it."""
    inline = """
{{{input.steps}}}
prompts:
  facts: "Facts: {{{input.text}}}."
"""
    steps = f"effects:\n  {A}\n  - {{type: yield, name: b, template: '{{{{> facts}}}} {{{{a.value}}}}'}}"
    read = _child(inline, "b", steps=steps, text=text)
    assert read == f"Facts: {text.replace(chr(92) + 'x7b', '{')}. A"


def test_the_expression_of_a_cel_tool_has_the_value_as_it_is() -> None:
    inline = (
        f"effects:\n  {A}\n"
        "  - {type: tool, name: b, provider: ' CEL', params: {expr: \"'{{{input.text}}}'.size()\"}}"
    )
    assert _child(inline, "b", text="{{x}}") == 5


@pytest.mark.parametrize(
    "params",
    [
        "{from: 'x', to: '{{{input.text}}}'}",
        "{to: '{{{input.text}}}', from: 'x', context: 1}",
        "{from: '{{{input.text}}}', to: 'x'}",
    ],
)
def test_a_param_called_from_is_no_reference(params: str) -> None:
    inline = (
        f"effects:\n  {A}\n  - {{type: tool, name: b, provider: diff_patch, params: {params}}}"
    )
    read = _child(inline, "b", text="{{prime.a.value}}")
    assert "{{prime.a.value}}" in read


def test_a_mapping_with_from_and_other_keys_is_no_reference() -> None:
    inline = f"""
effects:
  {A}
  - type: tool
    name: b
    provider: json
    params:
      mode: stringify
      input:
        mail: {{from: "me", to: "you", body: "{{{{{{input.text}}}}}}"}}
        number: {{from: 1, default: "{{{{{{input.text}}}}}}"}}
        missing: {{from: prime.no.value, default: "{{{{{{input.text}}}}}}"}}
"""
    text = "{{prime.a.value}}"
    assert json.loads(_child(inline, "b", text=text)) == {
        "mail": {"from": "me", "to": "you", "body": text},
        "number": {"from": 1, "default": text},
        "missing": text,
    }


#: Below what a value brings, a step of the document's own. With only a mark in
#: place of the first value, none of these is YAML.
LAST = """- type: yield
    name: last
    template: "{{{input.text}}}"
"""
LAST_BLOCK = """- type: yield
    name: last
    template: |-
      {{{input.text}}}
"""
LAST_JSON = '- {"type":"yield","name":"last","template":"{{{input.text}}}"}'


@pytest.mark.parametrize("last", [LAST, LAST_BLOCK, LAST_JSON])
@pytest.mark.parametrize(
    ("before", "brought"),
    [
        ("{{{input.brought}}}", "effects:\n  - {b}\n  - {c}"),
        ("name: x\n{{{input.brought}}}\n", "effects:\n  - {b}\n  - {c}"),
        ("effects:\n  {{{input.brought}}}", "- {b}\n  - {c}"),
        ("effects:\n  {{{input.brought}}}\n  {{{input.more}}}", "- {b}"),
        ("{{{input.brought}}}\n  {{{input.more}}}", "effects:\n  - {b}"),
        ("{{{input.brought}}}\n  - {{{input.step}}}", "effects:\n  - {b}"),
    ],
)
def test_a_step_below_what_a_value_brings(before: str, brought: str, last: str) -> None:
    """The tags of the steps that it brings are the child's, and a value in the
    step below is no tag."""
    b = "{type: yield, name: b, template: '{{prime.a.value}}'}"
    c = "{type: yield, name: c, template: '{{b.value}}'}"
    first = "{type: yield, name: a, template: A}\n  - " + b
    read = _child(
        f"{before}\n  {last}",
        "b",
        "c",
        "last",
        brought=brought.replace("{b}", first).replace("{c}", c),
        more=f"- {c}",
        step=c,
        text="{{prime.a.value}}",
    )
    assert read == {"b": "A", "c": "A", "last": "{{prime.a.value}}"}


@pytest.mark.parametrize(
    "fields",
    [
        "provider: json\n    params:\n      mode: stringify\n      {{{input.fields}}}",
        "provider: json\n    params: # {{{input.no}}}\n      mode: stringify\n      {{{input.fields}}}",
    ],
)
def test_lines_of_data_that_a_value_brings_are_data(fields: str) -> None:
    inline = f"effects:\n  {A}\n  - type: tool\n    name: b\n    {fields}"
    read = _child(inline, "b", fields="input: '{{prime.a.value}}'", no="x")
    assert read == '"{{prime.a.value}}"'


def test_fields_of_a_step_that_a_value_brings_are_the_childs() -> None:
    inline = f"effects:\n  {A}\n  - type: yield\n    {{{{{{input.fields}}}}}}\n    name: b"
    assert _child(inline, "b", fields="template: '{{prime.a.value}}'") == "A"


@pytest.mark.parametrize("below", ["", "\n  {{{input.step}}}\n  - {type: yield, name: c, template: C}"])
def test_a_value_below_a_field_that_a_value_names_is_data(below: str) -> None:
    inline = f"effects:\n  {A}\n  - type: yield\n    name: b\n    {{{{{{input.key}}}}}}:\n      {{{{{{input.text}}}}}}"
    step = "- {type: yield, name: d, template: D}"
    read = _child(inline + below, "b", key="template", text="{{prime.a.value}}", step=step)
    assert read == "{{prime.a.value}}"


@pytest.mark.parametrize("below", ["", "\n  - {type: yield, name: c, template: C}"])
def test_a_value_below_one_that_opens_a_block_of_text_is_data(below: str) -> None:
    """The value above it can bring a field, and that is all there is to tell."""
    inline = (
        f"effects:\n  {A}\n  - type: yield\n    name: b\n"
        "    {{{input.head}}}\n      {{{input.text}}}"
    )
    read = _child(inline + below, "b", head="template: |-", text="{{prime.a.value}}")
    assert read == "{{prime.a.value}}"


def test_a_value_in_a_document_that_can_not_be_told_apart_is_data() -> None:
    """The last line goes on with a step of the value."""
    inline = "{{{input.plan}}}\n    template: '{{{input.text}}}'"
    plan = f"effects:\n  {A}\n  - type: yield\n    name: b"
    assert _child(inline, "b", plan=plan, text="{{prime.a.value}}") == "{{prime.a.value}}"


@pytest.mark.parametrize(("places", "expected"), [(50, "A"), (51, "{{prime.a.value}}")])
def test_so_many_places_for_a_value_are_tried(places: int, expected: str) -> None:
    """Each try reads the whole text. Beyond the limit their values are text."""
    lines = "".join(
        f"  {{{{{{input.s{n}}}}}}}\n  - {{type: yield, name: k{n}, template: K}}\n"
        for n in range(places)
    )
    steps = {
        f"s{n}": f"- {{type: yield, name: s{n}, template: '{{{{prime.a.value}}}}'}}"
        for n in range(places)
    }
    read = _child(f"effects:\n  {A}\n{lines}", "s0", f"s{places - 1}", **steps)
    assert set(read.values()) == {expected}


def test_a_key_is_written_as_it_reads() -> None:
    inline = f"""
effects:
  {A}
  - type: tool
    name: b
    provider: json
    params:
      mode: stringify
      input: {{"{{{{prime.a.value}}}}": 1, "{{{{{{input.text}}}}}}": {{"x {{{{{{input.text}}}}}}": 2}}}}
"""
    read = _child(inline, "b", text="{{a.value}}")
    assert json.loads(read) == {"{{prime.a.value}}": 1, "{{a.value}}": {"x {{a.value}}": 2}}


@pytest.mark.parametrize(
    ("tag", "is_said"),
    [
        ("{{prime.facts.value}}", True),
        ("{{#prime.facts}}x{{/prime.facts}}", True),
        ("{{facts.value}}", True),
        ("{{> facts}}", True),
        ("{{prime.other.value}}", False),
    ],
)
def test_a_name_in_a_plan_and_beside_its_reflector(tag: str, is_said: bool) -> None:
    """A reflector's plan is rendered against the node that has the reflector."""
    plan = {"effects": [_step("facts", "own"), _step("other", "x"), _step("b", tag)]}
    clashes: list[str] = []
    beside = {"value": None, "meta": {}, "facts": {"value": "around"}}
    render_child_document(
        plan, beside, declared={}, known_effect_names=frozenset(), clashes=clashes
    )
    assert bool(clashes) == is_said


def test_a_value_passes_two_children_as_text() -> None:
    inner = "effects: [{type: yield, name: c, template: '{{{prime.evil.value}}}{{prime.b.value}}'}]"
    middle = {
        "effects": [
            _step("b", "B"),
            {"type": "use", "name": "v", "inline": inner, "outputs": {"c": "prime.c.value"}},
            _step("out", "{{{prime.v.value.c}}}"),
        ]
    }
    evil = _step("evil", "{{{input.evil}}}")
    read = _child(yaml.safe_dump(middle), "out", before=(evil,), evil="{{prime.b.value}}")
    assert read == "{{prime.b.value}}B"


def test_a_document_that_is_a_value_keeps_its_own_tags() -> None:
    plan = f"effects:\n  {A}\n  - {{type: yield, name: b, template: '{{{{prime.a.value}}}}'}}"
    assert _child("{{{input.plan}}}", "b", plan=plan) == "A"
    steps = "{type: yield, name: b, template: '{{prime.a.value}}'}"
    inline = f"""
effects:
  {A}
  - {{{{{{input.steps}}}}}}
  - {{type: yield, name: c, template: '{{{{{{input.evil}}}}}}'}}
"""
    read = _child(inline, "b", "c", steps=steps, evil=EVIL)
    assert read == {"b": "A", "c": EVIL}


def test_a_json_value_is_still_a_mapping() -> None:
    inline = (
        f"effects:\n  {A}\n  - type: tool\n    name: b\n    provider: json\n"
        "    params: {mode: stringify, input: {{{input.data}}}}\n"
        "  - {type: yield, name: c, template: '{{{prime.a.value}}}{{{prime.b.value}}}'}"
    )
    read = _child(inline, "c", data={"k": "{{prime.a.value}}"})
    assert read == 'A{"k": "{{prime.a.value}}"}'


def test_the_digest_is_that_of_the_text_as_it_reads() -> None:
    inline = f"effects:\n  {A}\n  - {{type: yield, name: b, template: '{{{{TAG}}}}'}}"
    for tag, text in (("prime.around.value", "O"), ("prime.a.value", "{{prime.a.value}}")):
        use = {"type": "use", "name": "u", "inline": inline.replace("TAG", tag)}
        node = _run([_step("around", "O"), use])["u"]
        read = inline.replace("{{TAG}}", text)
        assert node["meta"]["orchestration_sha256"] == hashlib.sha256(read.encode()).hexdigest()


@pytest.mark.parametrize("on_error", ["fail", "continue"])
def test_a_tool_that_does_not_exist_is_refused_before_the_first_step(on_error: str) -> None:
    inline = (
        f"effects:\n  {A}\n"
        "  - {type: tool, name: t, provider: nope, params: {}, on_error: " + on_error + "}"
    )
    use = {"type": "use", "name": "u", "inline": inline, "on_error": "continue"}
    node = _run([use])["u"]
    assert "Unknown plugin: 'nope'. Supported plugins: 7z, " in node["meta"]["error"]
    assert not node["meta"]["child_errors"]
