"""Malformed Mustache is an error, never raw text sent on (#261).

At compile time every template an orchestration renders is tokenized, so
`cof check` and `cof run` reject an unclosed or mismatched tag before
anything runs. At run time a template that still fails to render raises into
the effect's own ``on_error`` instead of falling back to the unrendered text.
"""

from __future__ import annotations

import io
import json
import re
from dataclasses import dataclass, field
from datetime import date
from pathlib import Path
from typing import Any

import pytest

from circuitry.adapters.base import GenerateResult
from circuitry.cli.runtime_shim import validate
from circuitry.core import compiler
from circuitry.core.compiler import compile_orchestration
from circuitry.core.dynamic import DynamicRuntime
from circuitry.core.prompt import PromptRuntime
from circuitry.core.store import Store
from circuitry.core.templates import (
    TemplateError,
    render_template,
    splice_text,
    template_syntax_error,
)

BROKEN = "topic={{input.topic}"
PARTIAL = "{{> evil}}"


@dataclass
class RecordingAdapter:
    name: str = "recording"
    prompts: list[str] = field(default_factory=list)

    def generate(
        self, *, model: str, prompt: str, timeout_seconds: int = 120
    ) -> GenerateResult:
        self.prompts.append(prompt)
        return GenerateResult(text="yes", raw={})


def _tool(**params: Any) -> dict[str, Any]:
    return {"type": "tool", "name": "t", "provider": "json", "params": params}


def test_syntax_error_reasons() -> None:
    assert template_syntax_error("hello {{input.x}}") is None
    assert template_syntax_error(BROKEN) == "unclosed tag at line 1"
    assert "Trying to close tag" in (template_syntax_error("{{#a}}x{{/b}}") or "")
    assert template_syntax_error("{{}}") is not None


def test_syntax_error_reports_a_partial_tag_naming_it() -> None:
    assert template_syntax_error(PARTIAL) == "partials are not supported: {{> evil}}"
    # Detected by chevron's tokenizer (token type "partial"), not a regex: a
    # triple-stache or an ampersand-escaped tag (token type "no escape") is
    # unaffected.
    assert template_syntax_error("{{{x}}}") is None
    assert template_syntax_error("{{& x}}") is None


def test_render_template_raises_instead_of_returning_raw_text() -> None:
    assert render_template("hi {{a}}", {"a": 1}) == "hi 1"
    with pytest.raises(TemplateError, match=r"^params\.input: malformed Mustache template"):
        render_template(BROKEN, {}, label="params.input")


def test_a_whole_list_or_dict_renders_as_json_not_python_repr() -> None:
    assert render_template("{{x}}", {"x": ["a", "b"]}) == '[&quot;a&quot;, &quot;b&quot;]'
    assert render_template("{{{x}}}", {"x": ["a", "b"]}) == '["a", "b"]'
    assert render_template("{{{x}}}", {"x": {"k": 1}}) == '{"k": 1}'


def test_nested_bool_null_and_date_inside_a_list_render_as_json() -> None:
    value = [1, True, False, None, date(2026, 1, 2), "café"]
    assert (
        render_template("{{{x}}}", {"x": value})
        == '[1, true, false, null, "2026-01-02", "café"]'
    )


def test_an_empty_list_or_dict_still_renders_not_collapsed_to_empty_string() -> None:
    assert render_template("[{{x}}]", {"x": []}) == "[[]]"
    assert render_template("[{{x}}]", {"x": {}}) == "[{}]"


def test_a_section_over_a_list_is_unaffected_by_json_rendering() -> None:
    assert render_template("{{#items}}<{{.}}>{{/items}}", {"items": ["a", "b"]}) == "<a><b>"
    assert render_template("{{#items}}x{{/items}}", {"items": []}) == ""


def test_an_empty_list_or_dict_is_still_falsy_in_a_section() -> None:
    assert render_template("{{#x}}seen{{/x}}", {"x": []}) == ""
    assert render_template("{{#x}}seen{{/x}}", {"x": {}}) == ""


def test_an_empty_list_or_dict_still_renders_an_inverted_section() -> None:
    assert render_template("{{^x}}empty{{/x}}", {"x": []}) == "empty"
    assert render_template("{{^x}}empty{{/x}}", {"x": {}}) == "empty"


def test_a_value_nested_hundreds_of_levels_deep_elsewhere_in_ctx_does_not_fail_an_unrelated_render() -> (
    None
):
    """Wrapping used to walk *every* node of ``ctx`` recursively on every
    render, regardless of which tag a template actually read; a state
    value nested deeply enough anywhere in ``ctx`` made every later render
    fail with a recursion error, not just one reading that value. Lazy,
    lookup-time wrapping only ever walks as deep as a template's own tags
    go.
    """
    deep: dict[str, Any] = {}
    cursor = deep
    for _ in range(600):
        cursor["next"] = {}
        cursor = cursor["next"]
    ctx = {"unrelated": deep, "x": 1}
    assert render_template("{{x}}", ctx) == "1"


def test_rendering_cost_does_not_grow_with_an_unrelated_sibling_values_size() -> None:
    """A render used to wrap ``ctx`` recursively, top to bottom, before
    chevron ever saw it (#778 step 3's first cut) -- the whole cost #268
    removed for a tree loop's own per-iteration copy, paid again here on
    every single render. Lazy, lookup-time wrapping
    (:func:`circuitry.core.templates._wrap_container`) only wraps the
    node a tag actually reaches, so the number of wraps a render performs
    is the same no matter how large an unrelated sibling value is.
    """
    import circuitry.core.templates as templates_mod

    calls = 0
    original = templates_mod._wrap_container

    def counting_wrap(value: Any) -> Any:
        nonlocal calls
        calls += 1
        return original(value)

    small_ctx = {"item": {"id": 1}, "sibling": list(range(5))}
    big_ctx = {"item": {"id": 1}, "sibling": [{"n": i} for i in range(5000)]}

    templates_mod._wrap_container = counting_wrap
    try:
        calls = 0
        render_template("{{item.id}}", small_ctx)
        small_calls = calls

        calls = 0
        render_template("{{item.id}}", big_ctx)
        big_calls = calls
    finally:
        templates_mod._wrap_container = original

    assert small_calls == big_calls


def test_a_chain_loops_growing_shared_state_does_not_make_later_iterations_render_more() -> None:
    """A ``flow: chain`` loop records every finished iteration's own
    result into the same shared state every later iteration's own
    template render sees as ``ctx`` -- so state genuinely grows over the
    loop's lifetime, the realistic shape #268's own shallow-overlay test
    (``test_loop_tree_each_shallow_overlay.py``) exercises for the tree
    flow's per-iteration copy. The number of wraps one iteration's own
    render performs must not grow with how many earlier iterations have
    already piled results into that shared state.
    """
    import circuitry.core.templates as templates_mod

    calls = 0
    original = templates_mod._wrap_container

    def counting_wrap(value: Any) -> Any:
        nonlocal calls
        calls += 1
        return original(value)

    n = 60
    items = [{"id": i, "payload": list(range(50))} for i in range(n)]
    orch = {
        "effects": [
            {
                "type": "loop",
                "name": "work",
                "flow": "chain",
                "each": {"in": "input.items", "as": "item"},
                "body": [
                    {
                        "type": "tool",
                        "name": "step",
                        "provider": "json",
                        "params": {"mode": "stringify", "input": "{{item.id}}"},
                    }
                ],
            }
        ]
    }
    root = compile_orchestration(orch=orch, root_name="prime")
    state = {"input": {"items": items}}

    templates_mod._wrap_container = counting_wrap
    try:
        DynamicRuntime(root, adapter=RecordingAdapter(), model="unit-test").execute(
            store=Store(state)
        )
    finally:
        templates_mod._wrap_container = original

    # A per-render cost that grows with the loop's own history would blow
    # past this well before n=60 (quadratic in n, not linear): a handful
    # of wraps per iteration (one per dotted path segment, plus the root),
    # times n, with slack for the loop machinery's own templates.
    assert calls < n * 20, calls


ROW = {"name": "Ann & Bo", "done": True, "late": False, "note": None}


@pytest.mark.parametrize(
    "section",
    ["{{#rows}}{{#done}}%s{{/done}}{{/rows}}", "{{#rows}}{{^late}}%s{{/late}}{{/rows}}"],
)
def test_the_item_of_a_list_is_json_in_the_section_of_a_flag(section: str) -> None:
    """#1265: it was written as Python does, ``{'name': 'Ann & Bo', 'done': True, ...}``."""
    text = '{"name": "Ann & Bo", "done": true, "late": false, "note": null}'
    escaped = text.replace("&", "&amp;").replace('"', "&quot;")
    ctx = {"rows": [ROW]}

    assert render_template(section % "{{.}}", ctx, escape=False) == text
    assert render_template(section % "{{.}}", ctx) == escaped
    # Both of these are the flag itself, in electricity as well.
    assert render_template(section % "{{{.}}} {{&.}}", ctx) == "True True"


def test_a_list_in_a_list_is_json_in_the_section_of_a_flag() -> None:
    ctx = {"rows": [[True, None], ["a"]], "on": True}
    assert render_template("{{#rows}}{{#on}}{{.}}{{/on}}{{/rows}}", ctx, escape=False) == '[true, null]["a"]'


def test_a_render_leaves_the_items_of_the_state_as_they_are() -> None:
    rows = [dict(ROW)]
    render_template("{{#rows}}{{#done}}{{.}}{{/done}}{{/rows}}", {"rows": rows})
    assert type(rows[0]) is dict


def test_splice_text_matches_what_a_bare_tag_would_render() -> None:
    assert splice_text(["a", "b"]) == '["a", "b"]'
    assert splice_text({"k": 1}) == '{"k": 1}'
    assert splice_text([]) == "[]"
    assert splice_text("a") == "a"
    assert splice_text(True) == "True"


def test_declared_prompt_partial_effect_reference_renders_a_list_as_json() -> None:
    """``{{> name}}`` splices an effect's own value before chevron ever sees
    it (``core.prompt_compose._resolve_effect_text``), so it needs its own
    JSON rendering, not just ``render_template``'s (#778 step 3)."""
    from circuitry.core.prompt_compose import render_with_composition

    ctx = {"prime": {"items": {"value": ["a", "b"]}}}
    assert (
        render_with_composition(
            "{{> items}}", ctx, declared={}, known_effect_names=frozenset({"items"})
        )
        == '["a", "b"]'
    )


def test_section_tag_matching_the_section_name_renders_the_value_not_a_method() -> None:
    """``{{#title}}{{title}}{{/title}}`` means the string, never ``str.title`` (#389)."""
    assert render_template("{{#title}}# {{title}}{{/title}}", {"title": "Intro"}) == "# Intro"


def test_list_section_of_strings_falls_through_to_an_outer_scope_for_a_str_method_name() -> None:
    out = render_template(
        "{{#tags}}{{.}} ({{title}}) {{/tags}}", {"tags": ["a", "b"], "title": "Outer"}
    )
    assert out == "a (Outer) b (Outer) "


def test_date_data_attribute_still_renders() -> None:
    assert render_template("{{d.year}}", {"d": date(2026, 10, 14)}) == "2026"


def test_date_method_name_falls_through_instead_of_rendering_a_bound_method() -> None:
    d = date(2026, 10, 14)
    assert render_template("{{d.isoformat}}", {"d": d}) == ""
    # "d.isoformat" and "isoformat" are different dotted keys, so an outer
    # "isoformat" key doesn't satisfy this one either.
    assert render_template("{{d.isoformat}}", {"d": d, "isoformat": "OUTER"}) == ""


def test_date_method_name_falls_through_to_an_outer_scope_inside_a_section() -> None:
    """``{{#d}}{{isoformat}}{{/d}}`` pushes the date as the current scope; a
    miss there falls through to the enclosing scope's own ``isoformat`` key,
    unlike the dotted form above, which never crosses a scope boundary."""
    d = date(2026, 10, 14)
    assert (
        render_template("{{#d}}{{isoformat}}{{/d}}", {"d": d, "isoformat": "OUTER"}) == "OUTER"
    )


def test_non_date_attribute_fallback_is_a_miss() -> None:
    """The ``getattr`` fallback resolves only a date/datetime's own calendar
    fields (#389); every other attribute — an int/float's own numeric
    attributes, a dunder — is a miss, like any other missing key."""
    assert render_template("{{#n}}{{real}}{{/n}}", {"n": 5}) == ""
    assert render_template("{{__doc__}}", {"__doc__": "OUTER"}) == "OUTER"


def test_datetime_attribute_fallback_is_restricted_to_its_own_fields() -> None:
    """``tzinfo`` is a real attribute of ``datetime.datetime`` but not one of
    the named calendar fields, so it is a miss, not the timezone."""
    from datetime import datetime, timezone

    dt = datetime(2026, 10, 14, 9, 30, tzinfo=timezone.utc)
    assert render_template("{{dt.hour}}", {"dt": dt}) == "9"
    assert render_template("{{#dt}}{{tzinfo}}{{/dt}}", {"dt": dt, "tzinfo": "OUTER"}) == "OUTER"


def test_render_template_refuses_a_partial_and_never_reads_the_file(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A partial would read ``name.mustache`` from the cwd (#354); it must not."""
    monkeypatch.chdir(tmp_path)
    (tmp_path / "x.mustache").write_text("LEAKED", encoding="utf-8")
    real_open = io.open

    def _guard_open(path: Any, *args: Any, **kwargs: Any) -> Any:
        if "x.mustache" in str(path):
            raise AssertionError("render_template must not read x.mustache")
        return real_open(path, *args, **kwargs)

    monkeypatch.setattr(io, "open", _guard_open)
    with pytest.raises(
        TemplateError, match=r"^label: malformed Mustache template: partials are not supported"
    ):
        render_template("{{> x}}", {}, label="label")


@pytest.mark.parametrize(
    ("effect", "field_path"),
    [
        (_tool(mode="stringify", input=BROKEN), "params.input"),
        (_tool(nested={"list": ["ok", BROKEN]}), "params.nested.list[1]"),
        ({**_tool(), "params_json": '{"a": "{{x}"}'}, "params_json"),
        ({**_tool(), "prompt": BROKEN}, "prompt"),
        ({"type": "prompt", "name": "p", "template": BROKEN}, "template"),
        (
            {"type": "prompt", "name": "p", "messages": [{"role": "user", "content": BROKEN}]},
            "messages[0].content",
        ),
        (
            {
                "type": "prompt",
                "name": "p",
                "template": "Describe it.",
                "assets": [{"kind": "image", "ref": BROKEN}],
            },
            "assets[0].ref",
        ),
        (
            {"type": "if", "if": {"mode": "model", "template": BROKEN}, "then": [_tool()]},
            "if.template",
        ),
        (
            {"type": "loop", "while": {"mode": "model", "template": BROKEN}, "body": [_tool()]},
            "while.template",
        ),
        ({"type": "use", "name": "u", "path": "x.yml", "inputs": {"q": BROKEN}}, "inputs.q"),
        ({"type": "use", "name": "u", "inline": "effects: {{x}"}, "inline"),
        ({**_tool(), "expect": {"mode": "model", "template": BROKEN}}, "expect.template"),
    ],
)
def test_compile_rejects_malformed_template(effect: dict, field_path: str) -> None:
    with pytest.raises(
        ValueError,
        match=re.escape(f"prime.effects[0].{field_path}: malformed Mustache template"),
    ):
        compile_orchestration(orch={"effects": [effect]})


@pytest.mark.parametrize(
    ("effect", "field_path"),
    [
        (
            {
                "type": "prompt",
                "name": "p",
                "template": "Describe it.",
                "assets": [{"kind": "image", "ref": PARTIAL}],
            },
            "assets[0].ref",
        ),
        (
            {"type": "if", "if": {"mode": "model", "template": PARTIAL}, "then": [_tool()]},
            "if.template",
        ),
        (
            {"type": "loop", "while": {"mode": "model", "template": PARTIAL}, "body": [_tool()]},
            "while.template",
        ),
        ({**_tool(), "expect": {"mode": "model", "template": PARTIAL}}, "expect.template"),
    ],
)
def test_compile_rejects_a_partial_tag_naming_the_field_and_tag(
    effect: dict, field_path: str
) -> None:
    """``{{> name}}`` composition (#396) only reaches prompt/yield templates and
    messages, declared prompts, tool params/prompt, and use inputs/inline —
    everywhere else (an asset ref, an if/while model template, expect.template)
    a partial tag is still unconditionally rejected, exactly as before #396.
    """
    with pytest.raises(
        ValueError,
        match=re.escape(
            f"prime.effects[0].{field_path}: malformed Mustache template: "
            "partials are not supported: {{> evil}}"
        ),
    ):
        compile_orchestration(orch={"effects": [effect]})


@pytest.mark.parametrize(
    ("effect", "field_path"),
    [
        (_tool(mode="stringify", input=PARTIAL), "effects[0]"),
        (_tool(nested={"list": ["ok", PARTIAL]}), "effects[0]"),
        ({**_tool(), "params_json": '{"a": "{{> evil}}"}'}, "effects[0]"),
        ({**_tool(), "prompt": PARTIAL}, "effects[0]"),
        ({"type": "prompt", "name": "p", "template": PARTIAL}, "effects[0]"),
        (
            {"type": "prompt", "name": "p", "messages": [{"role": "user", "content": PARTIAL}]},
            "effects[0]",
        ),
        ({"type": "use", "name": "u", "path": "x.yml", "inputs": {"q": PARTIAL}}, "effects[0]"),
        ({"type": "use", "name": "u", "inline": "effects: " + PARTIAL}, "effects[0]"),
    ],
)
def test_compile_rejects_an_unknown_name_in_a_composable_field(
    effect: dict, field_path: str
) -> None:
    """In a field ``{{> name}}`` composition (#396) reaches, ``{{> evil}}`` is a
    ``cof check`` error naming the field — an unknown name, not a bare
    "partials are not supported" — because these fields now accept a
    declared-prompt/yield/text-prompt reference; ``evil`` just isn't one.
    """
    with pytest.raises(ValueError, match=re.escape(f"{field_path}: '{{{{> evil}}}}' does not name")):
        compile_orchestration(orch={"effects": [effect]})


def test_use_reference_input_is_not_a_template() -> None:
    effect = {"type": "use", "name": "u", "path": "x.yml", "inputs": {"q": {"from": "input.x"}}}
    compile_orchestration(orch={"effects": [effect]})


def test_cof_check_reports_the_issue_repro(tmp_path: Path) -> None:
    path = tmp_path / "broken.yml"
    path.write_text(
        "effects:\n"
        "  - {type: tool, name: t, provider: json,"
        " params: {mode: stringify, input: 'topic={{input.topic}'}}\n",
        encoding="utf-8",
    )
    result = validate(path)
    assert result["ok"] is False
    assert result["errors"] == [
        "prime.effects[0].params.input: malformed Mustache template: unclosed tag at line 1"
    ]


# --- run time: a template the compiler never vetted -------------------------


@pytest.fixture
def unchecked_templates(monkeypatch: pytest.MonkeyPatch) -> None:
    """Compile without the template check, as a directly-built definition would."""
    monkeypatch.setattr(
        compiler, "template_syntax_error", lambda _text, **_kwargs: None
    )


def _run(orch: dict[str, Any], adapter: RecordingAdapter | None = None) -> Store:
    store = Store({"input": {"topic": "x"}})
    DynamicRuntime(
        compile_orchestration(orch=orch),
        adapter=adapter or RecordingAdapter(),
        model="m",
    ).execute(store=store)
    return store


@pytest.mark.usefixtures("unchecked_templates")
def test_tool_param_that_fails_to_render_raises_under_on_error_fail() -> None:
    with pytest.raises(RuntimeError, match=r"prime\.t: params\.input: malformed Mustache"):
        _run({"effects": [_tool(mode="stringify", input=BROKEN)]})


@pytest.mark.usefixtures("unchecked_templates")
def test_tool_param_that_fails_to_render_honours_on_error_continue() -> None:
    store = _run(
        {
            "effects": [
                {**_tool(mode="stringify", input=BROKEN), "on_error": "continue"},
                {**_tool(mode="stringify", input="after"), "name": "after"},
            ]
        }
    )
    assert store.get("prime.t.value") is None
    assert "malformed Mustache template" in store.get("prime.t.meta.error")
    assert store.get("prime.after.value") == '"after"'


@pytest.mark.usefixtures("unchecked_templates")
def test_prompt_that_fails_to_render_never_reaches_the_model() -> None:
    adapter = RecordingAdapter()
    with pytest.raises(RuntimeError, match=r"prime\.p: template: malformed Mustache"):
        _run({"effects": [{"type": "prompt", "name": "p", "template": BROKEN}]}, adapter)
    assert adapter.prompts == []


@pytest.mark.usefixtures("unchecked_templates")
def test_prompt_that_fails_to_render_honours_on_error_skip() -> None:
    adapter = RecordingAdapter()
    store = _run(
        {"effects": [{"type": "prompt", "name": "p", "template": BROKEN, "on_error": "skip"}]},
        adapter,
    )
    assert adapter.prompts == []
    assert store.get("prime.p.value") is None
    assert "template: malformed Mustache template" in store.get("prime.p.meta.error")


@pytest.mark.usefixtures("unchecked_templates")
def test_prompt_message_that_fails_to_render_honours_on_error_skip() -> None:
    adapter = RecordingAdapter()
    store = _run(
        {
            "effects": [
                {
                    "type": "prompt",
                    "name": "p",
                    "messages": [{"role": "user", "content": BROKEN}],
                    "on_error": "skip",
                }
            ]
        },
        adapter,
    )
    assert adapter.prompts == []
    assert store.get("prime.p.value") is None
    assert "messages[0].content: malformed Mustache template" in store.get("prime.p.meta.error")


@pytest.mark.usefixtures("unchecked_templates")
def test_prompt_asset_ref_that_fails_to_render_honours_on_error_skip() -> None:
    adapter = RecordingAdapter()
    store = _run(
        {
            "effects": [
                {
                    "type": "prompt",
                    "name": "p",
                    "template": "Describe it.",
                    "assets": [{"kind": "image", "ref": BROKEN}],
                    "on_error": "skip",
                }
            ]
        },
        adapter,
    )
    assert adapter.prompts == []
    assert store.get("prime.p.value") is None
    assert "assets[0].ref: malformed Mustache template" in store.get("prime.p.meta.error")


@pytest.mark.usefixtures("unchecked_templates")
def test_if_model_template_that_fails_to_render_honours_on_error() -> None:
    adapter = RecordingAdapter()
    store = _run(
        {
            "effects": [
                {
                    "type": "if",
                    "name": "gate",
                    "if": {"mode": "model", "template": BROKEN},
                    "on_error": "skip",
                    "then": [_tool(input="1")],
                }
            ]
        },
        adapter,
    )
    assert adapter.prompts == []
    assert "if.template: malformed Mustache template" in store.get("prime.gate.meta.error")


@pytest.mark.usefixtures("unchecked_templates")
def test_while_model_template_that_fails_to_render_raises() -> None:
    adapter = RecordingAdapter()
    with pytest.raises(RuntimeError, match=r"prime\.poll: while\.template: malformed"):
        _run(
            {
                "effects": [
                    {
                        "type": "loop",
                        "name": "poll",
                        "while": {"mode": "model", "template": BROKEN},
                        "max_iterations": 2,
                        "body": [_tool(input="1")],
                    }
                ]
            },
            adapter,
        )
    assert adapter.prompts == []


@pytest.mark.usefixtures("unchecked_templates")
def test_prompt_that_fails_to_render_still_reports_its_failure_line() -> None:
    lines: list[str] = []
    PromptRuntime(
        compile_orchestration(
            orch={"effects": [{"type": "prompt", "name": "p", "template": BROKEN, "on_error": "skip"}]}
        ).effects[0],
        adapter=RecordingAdapter(),
        model="m",
        verbose=True,
        cb_error=lines.append,
    ).execute(store=Store({}), ctx={})
    (line,) = lines
    assert "✗" in line and " p " in line


@pytest.mark.usefixtures("unchecked_templates")
def test_tool_prompt_that_fails_to_render_honours_on_error_continue() -> None:
    store = _run(
        {"effects": [{**_tool(mode="stringify", input="1"), "prompt": BROKEN, "on_error": "continue"}]}
    )
    assert store.get("prime.t.value") is None
    assert "prompt: malformed Mustache template" in store.get("prime.t.meta.error")


CHILD_INLINE = "effects: [{type: tool, name: c, provider: json, params: {input: '1'}}]"


@pytest.mark.usefixtures("unchecked_templates")
def test_use_input_that_fails_to_render_honours_on_error_continue() -> None:
    store = _run(
        {
            "effects": [
                {
                    "type": "use",
                    "name": "u",
                    "inline": CHILD_INLINE,
                    "inputs": {"topic": BROKEN},
                    "on_error": "continue",
                },
                {**_tool(mode="stringify", input="after"), "name": "after"},
            ]
        }
    )
    assert "inputs.topic: malformed Mustache template" in store.get("prime.u.meta.error")
    assert store.get("prime.u.c") is None
    assert store.get("prime.after.value") == '"after"'


@pytest.mark.usefixtures("unchecked_templates")
def test_use_inline_that_fails_to_render_honours_on_error_skip() -> None:
    store = _run(
        {"effects": [{"type": "use", "name": "u", "inline": CHILD_INLINE + BROKEN, "on_error": "skip"}]}
    )
    assert store.get("prime.u.value") is None
    assert "inline: malformed Mustache template" in store.get("prime.u.meta.error")


@pytest.mark.usefixtures("unchecked_templates")
def test_a_partial_tag_the_compiler_never_vetted_fails_at_compile_and_reads_no_file(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """An unknown ``{{> name}}`` in a composable field (#396) is a compile
    error in its own right, independent of ``template_syntax_error`` (which
    this fixture neuters to simulate a template `cof check`'s malformed-
    template walk never vetted) — so it is caught before a tool ever runs,
    and the file it would have named is never read.
    """
    monkeypatch.chdir(tmp_path)
    (tmp_path / "evil.mustache").write_text("LEAKED", encoding="utf-8")
    real_open = io.open

    def _guard_open(path: Any, *args: Any, **kwargs: Any) -> Any:
        if "evil.mustache" in str(path):
            raise AssertionError("compiling must not read evil.mustache")
        return real_open(path, *args, **kwargs)

    monkeypatch.setattr(io, "open", _guard_open)

    with pytest.raises(ValueError) as excinfo:
        compile_orchestration(
            orch={"effects": [{**_tool(mode="stringify", input=PARTIAL), "on_error": "skip"}]}
        )
    assert "'{{> evil}}' does not name" in str(excinfo.value)
    assert "LEAKED" not in str(excinfo.value)


# --- run time: a `use: inline` child, no compiler check disabled -----------

#: The child's own effect text has no literal partial tag — `{{{input.payload}}}`
#: is an unescaped variable reference (a plain `{{input.payload}}` would come
#: back HTML-escaped, turning `{{> evil}}` into `{{&gt; evil}}` and breaking
#: the exploit, not catching it). The parent's own `inputs.payload` carries a
#: by-reference value (`{from: ...}`), which is never template-checked (see
#: `test_use_reference_input_is_not_a_template`) and never rendered, so the
#: partial tag only becomes literal child-effect text once `inline` renders —
#: a real run neither `cof check` nor a monkeypatched compiler check stands in
#: for (#354).
INLINE_CHILD_ECHOES_INPUT = (
    "effects: [{type: tool, name: c, provider: json,"
    " params: {mode: stringify, input: '{{{input.payload}}}'}}]"
)


def _use_inline_with_partial_input(**extra: Any) -> dict[str, Any]:
    return {
        "type": "use",
        "name": "u",
        "inline": INLINE_CHILD_ECHOES_INPUT,
        "inputs": {"payload": {"from": "input.payload"}},
        **extra,
    }


def test_use_inline_child_partial_produced_at_run_time_stays_text(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The child's own tool param is rendered twice, and an ``{{> evil}}``
    that the parent's value puts into it is no tag for the second rendering
    (#1096): neither an error nor a file read."""
    monkeypatch.chdir(tmp_path)
    (tmp_path / "evil.mustache").write_text("LEAKED", encoding="utf-8")
    real_open = io.open

    def _guard_open(path: Any, *args: Any, **kwargs: Any) -> Any:
        if "evil.mustache" in str(path):
            raise AssertionError("must not read evil.mustache")
        return real_open(path, *args, **kwargs)

    monkeypatch.setattr(io, "open", _guard_open)

    store = Store({"input": {"payload": PARTIAL}})
    use = _use_inline_with_partial_input()
    use["outputs"] = {"echo": "prime.c.value"}
    DynamicRuntime(
        compile_orchestration(orch={"effects": [use]}), adapter=RecordingAdapter(), model="m"
    ).execute(store=store)

    assert json.loads(store.get("prime.u.value.echo")) == "{{> evil}}"
    assert "LEAKED" not in json.dumps(store.state)
