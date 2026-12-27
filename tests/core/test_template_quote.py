"""Text that is quoted in a template holds no tags, for chevron and for the code
that looks for tags with a pattern (#1096)."""

from __future__ import annotations

import pytest

from circuitry.core.complexity import _extract_references
from circuitry.core.decompose import _rewrite_exact, _rewrite_prefix
from circuitry.core.large_prompt import _tags
from circuitry.core.prompt_compose import (
    check_prompt_composition,
    inline_as_written,
    render_with_composition,
)
from circuitry.core.state_ns import validate_bare_input_refs
from circuitry.core.template_quote import (
    as_template,
    outside_quotes,
    quoted_at,
    without_quotes,
)
from circuitry.core.templates import TemplateError, render_template

TEXT = "{{doc}} {{> nobody}} {{#doc}}x{{/doc}} {{{doc}}} {"
QUOTED = as_template(TEXT, before_a_tag=True)


@pytest.mark.parametrize("tag", ["{{#a}}", "{{=<% %>=}}", "{{prime.a.value}}", "{{{", "<0%{{"])
def test_one_quote_is_enough_for_a_text_of_any_length(tag: str) -> None:
    text = tag * 1000
    template = as_template(text)
    assert len(template) < len(text) + 40
    assert render_template(template, {}) == text


@pytest.mark.parametrize(
    ("text", "number"),
    [("{{a}}{{", 0), ("{{<0%{{", 1), ("{{<0% <1% <<2% <3 <00% <4%{{", 3), ("{{ä<{{", 0)],
)
def test_the_delimiter_is_the_first_one_that_the_text_does_not_have(
    text: str, number: int
) -> None:
    template = as_template(text)
    assert template.startswith(f"{{{{=<{number}% ")
    assert render_template(template, {}) == text


def test_a_brace_before_a_tag_is_quoted() -> None:
    assert as_template("a{") == "a{"
    template = as_template("a{", before_a_tag=True) + "{{x}}"
    assert render_template(template, {"x": "X"}) == "a{X"


@pytest.mark.parametrize(
    "template",
    [
        "{{=<0% %0>=}}<0%a%0><0%={{ }}=%0>",
        "{{=<0% %1>=}}a<0%={{ }}=%1>",
        "{{=<% %>=}}{{a}}<%={{ }}=%>",
        "{{=<0% %0>=}}{{a}}",
    ],
)
def test_a_tag_in_other_delimiters_is_no_quote(template: str) -> None:
    assert quoted_at(template, 0) is None
    assert without_quotes(template) == template
    assert outside_quotes(str.upper, template) == template.upper()


def test_a_quote_names_no_step_and_no_input() -> None:
    template = f"{QUOTED} {{{{input.doc}}}}"
    document = {
        "interface": {"inputs": {"doc": {"type": "string"}}},
        "effects": [{"type": "yield", "name": "a", "template": template}],
    }
    validate_bare_input_refs(document)
    assert check_prompt_composition(document, declared={}) == []
    assert _extract_references(template) == (["input.doc"], [])
    assert [path for path, _ in _tags(template, {}, set())] == ["input.doc"]
    assert render_with_composition(template, {"input": {"doc": "D"}}) == TEXT + " D"


def test_the_scorer_takes_for_a_quote_what_everybody_else_does() -> None:
    """It has a pattern of its own, since it can't import the module."""
    template = "{{=<0% %0>=}}Write {{name}}: <0%input.x%0><0%={{ }}=%0> {{y}}"
    assert quoted_at(template, 0) is None
    assert _extract_references(template) == (["=<0% %0>=", "name", "y"], [])


def test_a_split_changes_the_tags_and_not_the_quotes() -> None:
    template = f"{QUOTED}{{{{doc}}}}"
    assert _rewrite_exact(template, "doc", "part") == f"{QUOTED}{{{{part}}}}"
    assert _rewrite_prefix(template, "doc", "part") == f"{QUOTED}{{{{part}}}}"


def test_the_steps_between_two_quoted_values_are_still_known() -> None:
    first = "- {type: yield, name: a, template: '{{x}}'}"
    text = as_template(f"{first}\n- {{type: yield, name: b, template: '{{{{y}}}}'}}")
    assert [step["name"] for step in inline_as_written(text)] == ["a", "b"]


def test_a_text_with_a_date_that_does_not_exist_is_no_document_yet() -> None:
    assert inline_as_written("effects: [{type: yield, name: a, template: 2024-02-30}]") is None


@pytest.mark.parametrize("escape", [True, False])
def test_a_declared_prompt_can_have_a_quote_but_no_other_delimiters(escape: bool) -> None:
    declared = {"p": f"{QUOTED}{{{{x}}}}"}
    document = {"effects": [{"type": "yield", "name": "a", "template": "{{> p}}"}]}
    assert check_prompt_composition(document, declared=declared) == []
    read = render_with_composition("{{> p}}{{y}}", {"x": "&", "y": 1}, declared=declared, escape=escape)
    assert read == f"{TEXT}&1"

    declared = {"p": f"{QUOTED}{{{{=<% %>=}}}}"}
    assert "set-delimiter" in check_prompt_composition(document, declared=declared)[0]
    with pytest.raises(TemplateError, match="set-delimiter"):
        render_with_composition("{{> p}}", {}, declared=declared)
