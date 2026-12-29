#!/usr/bin/env python3
"""Golden corpus for `compile_document` (issue #408's Test
strategy section) -- every effect type's happy path, every compile
error message `core/compiler.py`/`core/state_ns.py` raises that this
port implements, a CRLF document, and `use` cycles.

Deliberately out of scope (covered instead by
`generate_compiler_compose_corpus.py`): `prompts:`, `{{> name}}`
partials, and anything else from the compile-time half of #406.

Must be run with Python 3.11 (`actions/setup-python` 3.11 in CI). Usage:
    python3 generate_compiler_compile_corpus.py [--check]
"""

from __future__ import annotations

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from _compiler_corpus import render_corpus, run_case, write_or_check

OUTPUT = (
    Path(__file__).resolve().parent.parent
    / "crates"
    / "electricity-compiler"
    / "tests"
    / "golden"
    / "compile.json"
)


def doc(*, name: str = "doc.yml", text: str) -> dict:
    return {"name": name.rsplit(".", 1)[0], "files": {name: text}, "entry": name}


CASES: list[dict] = []


def add(case: dict) -> None:
    CASES.append(case)


# --- Happy paths: every effect type -----------------------------------

add(doc(
    text=(
        "effects:\n"
        "  - type: prompt\n"
        "    name: greet\n"
        "    template: 'Hello, {{input.name}}!'\n"
    )
))

add({
    "name": "prompt_with_messages",
    "files": {"doc.yml": (
        "effects:\n"
        "  - type: prompt\n"
        "    name: chat\n"
        "    messages:\n"
        "      - role: system\n"
        "        content: 'You are helpful.'\n"
        "      - role: user\n"
        "        content: 'Hi {{input.name}}'\n"
    )},
    "entry": "doc.yml",
})

add({
    "name": "prompt_json_with_schema",
    "files": {"doc.yml": (
        "effects:\n"
        "  - type: prompt\n"
        "    name: extract\n"
        "    template: 'Extract JSON'\n"
        "    prompt_type: json\n"
        "    schema:\n"
        "      type: object\n"
    )},
    "entry": "doc.yml",
})

add({
    "name": "tool_happy_path",
    "files": {"doc.yml": (
        "effects:\n"
        "  - type: tool\n"
        "    name: fetch\n"
        "    provider: shell\n"
        "    params:\n"
        "      command: 'echo {{input.name}}'\n"
        "      allowed_commands: ['echo']\n"
        "    retries:\n"
        "      max_attempts: 3\n"
        "      backoff_ms: 500\n"
        "    expect: 'value.ok == true'\n"
    )},
    "entry": "doc.yml",
})

add({
    "name": "tool_from_reference_param",
    "files": {"doc.yml": (
        "effects:\n"
        "  - type: tool\n"
        "    name: fetch\n"
        "    provider: shell\n"
        "    params:\n"
        "      command: {from: 'input.command', default: ls}\n"
    )},
    "entry": "doc.yml",
})

add({
    "name": "tool_params_bool_key",
    "files": {"doc.yml": (
        "effects:\n"
        "  - type: tool\n"
        "    name: fetch\n"
        "    provider: json\n"
        "    params:\n"
        "      yes: 1\n"
        "      mode: parse\n"
        "      input: x\n"
    )},
    "entry": "doc.yml",
})

# An int key (`1`) alongside an unrelated string key (`'2'`) that
# stringifies differently -- unlike an int key next to its own string
# spelling (`1` and `'1'`, which `electricity_json::stringify_key`
# always stringifies to the same `"1"` on both the golden JSON and the
# Rust-side projection, collapsing to one entry on *both* sides alike
# and so unable to tell a correct `Value`-keyed compiler from one that
# `py_str`-collapsed the two keys at compile time), `1`/`'2'` keep
# distinct stringified forms (`"1"`/`"2"`), so a `py_str`-collapsing
# compiler that mishandled the int key (e.g. rendering it as a float's
# `py_str`, or dropping it) still shows up as a `definition.params`
# mismatch here. `compile::params::tests::non_string_keys_are_kept_as_
# value_not_stringified` is the complementary Rust-only unit test for
# the same-stringified-form collision this golden case can't exercise.
add({
    "name": "tool_params_int_key",
    "files": {"doc.yml": (
        "effects:\n"
        "  - type: tool\n"
        "    name: fetch\n"
        "    provider: json\n"
        "    params:\n"
        "      1: one\n"
        "      '2': two\n"
        "      mode: parse\n"
        "      input: x\n"
    )},
    "entry": "doc.yml",
})

add({
    "name": "use_path_happy_path",
    "files": {
        "doc.yml": (
            "effects:\n"
            "  - type: use\n"
            "    name: sub\n"
            "    path: child.yml\n"
            "    inputs:\n"
            "      topic: '{{input.topic}}'\n"
            "    outputs:\n"
            "      result: {path: 'prime.sub.value'}\n"
        ),
        "child.yml": "effects: []\n",
    },
    "entry": "doc.yml",
})

add({
    "name": "use_inline_happy_path",
    "files": {"doc.yml": (
        "effects:\n"
        "  - type: use\n"
        "    name: sub\n"
        "    inline: 'effects: []'\n"
    )},
    "entry": "doc.yml",
})

add({
    "name": "yield_happy_path",
    "files": {"doc.yml": (
        "effects:\n"
        "  - type: yield\n"
        "    name: out\n"
        "    template: 'Value is {{input.n}}'\n"
    )},
    "entry": "doc.yml",
})

add({
    "name": "reflector_happy_path",
    "files": {"doc.yml": (
        "effects:\n"
        "  - type: reflector\n"
        "    name: think\n"
        "    effects:\n"
        "      - type: prompt\n"
        "        name: propose_steps\n"
        "        template: 'propose'\n"
    )},
    "entry": "doc.yml",
})

add({
    "name": "dynamic_nested_happy_path",
    "files": {"doc.yml": (
        "effects:\n"
        "  - type: dynamic\n"
        "    name: group\n"
        "    flow: tree\n"
        "    effects:\n"
        "      - type: prompt\n"
        "        name: a\n"
        "        template: 'a'\n"
        "      - type: prompt\n"
        "        name: b\n"
        "        template: 'b'\n"
        "    finally:\n"
        "      - type: prompt\n"
        "        name: cleanup\n"
        "        template: 'done'\n"
    )},
    "entry": "doc.yml",
})

add({
    "name": "conditional_cel_happy_path",
    "files": {"doc.yml": (
        "effects:\n"
        "  - type: if\n"
        "    name: branch\n"
        "    if:\n"
        "      mode: cel\n"
        "      expr: 'state.input.ok == true'\n"
        "    then:\n"
        "      - type: prompt\n"
        "        name: yes_branch\n"
        "        template: 'yes'\n"
        "    else:\n"
        "      - type: prompt\n"
        "        name: no_branch\n"
        "        template: 'no'\n"
    )},
    "entry": "doc.yml",
})

add({
    "name": "conditional_model_happy_path",
    "files": {"doc.yml": (
        "effects:\n"
        "  - type: if\n"
        "    if:\n"
        "      template: 'Is this true?'\n"
        "    then:\n"
        "      - type: prompt\n"
        "        name: yes_branch\n"
        "        template: 'yes'\n"
    )},
    "entry": "doc.yml",
})

add({
    "name": "loop_each_chain_happy_path",
    "files": {"doc.yml": (
        "effects:\n"
        "  - type: loop\n"
        "    name: iterate\n"
        "    each:\n"
        "      in: input.items\n"
        "      as: item\n"
        "    collect: handle\n"
        "    body:\n"
        "      - type: prompt\n"
        "        name: handle\n"
        "        template: 'item is {{item}}'\n"
    )},
    "entry": "doc.yml",
})

add({
    "name": "loop_while_happy_path",
    "files": {"doc.yml": (
        "effects:\n"
        "  - type: loop\n"
        "    name: poll\n"
        "    while:\n"
        "      mode: cel\n"
        "      expr: 'state.iter.index < 3'\n"
        "    body:\n"
        "      - type: prompt\n"
        "        name: tick\n"
        "        template: 'tick {{_loop_index}}'\n"
    )},
    "entry": "doc.yml",
})

add({
    "name": "loop_each_tree_happy_path",
    "files": {"doc.yml": (
        "effects:\n"
        "  - type: loop\n"
        "    name: parallel_iterate\n"
        "    flow: tree\n"
        "    each:\n"
        "      in: input.items\n"
        "    body:\n"
        "      - type: prompt\n"
        "        name: handle\n"
        "        template: 'item is {{item}}'\n"
    )},
    "entry": "doc.yml",
})

add({
    "name": "unnamed_loop_is_transparent",
    "files": {"doc.yml": (
        "effects:\n"
        "  - type: loop\n"
        "    each:\n"
        "      in: input.items\n"
        "    body:\n"
        "      - type: prompt\n"
        "        name: handle\n"
        "        template: 'item is {{item}}'\n"
    )},
    "entry": "doc.yml",
})

add({
    "name": "crlf_document",
    "files": {"doc.yml": (
        "effects:\r\n"
        "  - type: prompt\r\n"
        "    name: greet\r\n"
        "    template: |\r\n"
        "      line one\r\n"
        "      line two {{input.name}}\r\n"
    )},
    "entry": "doc.yml",
})


# --- Compile errors: _validate_name -------------------------------------

add(doc(name="bad.yml", text=(
    "effects:\n"
    "  - type: tool\n"
    "    name: 123\n"
    "    provider: shell\n"
)))
CASES[-1]["name"] = "name_must_be_string"

add(doc(text=(
    "effects:\n"
    "  - type: tool\n"
    "    name: '  '\n"
    "    provider: shell\n"
)))
CASES[-1]["name"] = "name_empty_whitespace"

add(doc(text=(
    "effects:\n"
    "  - type: tool\n"
    "    name: ' fetch'\n"
    "    provider: shell\n"
)))
CASES[-1]["name"] = "name_leading_whitespace"

add(doc(text=(
    "effects:\n"
    "  - type: tool\n"
    "    name: 'a.b'\n"
    "    provider: shell\n"
)))
CASES[-1]["name"] = "name_contains_dot"

add(doc(text=(
    "effects:\n"
    "  - type: tool\n"
    "    name: 'a b'\n"
    "    provider: shell\n"
)))
CASES[-1]["name"] = "name_contains_whitespace"

add(doc(text=(
    "effects:\n"
    "  - type: tool\n"
    "    name: 'iter_3'\n"
    "    provider: shell\n"
)))
CASES[-1]["name"] = "name_reserved_iter_pattern"

add(doc(text=(
    "effects:\n"
    "  - type: tool\n"
    "    name: 'value'\n"
    "    provider: shell\n"
)))
CASES[-1]["name"] = "name_reserved_structural_slot"

add(doc(text=(
    "effects:\n"
    "  - type: tool\n"
    "    name: '1abc'\n"
    "    provider: shell\n"
)))
CASES[-1]["name"] = "name_bad_pattern"

add(doc(text=(
    "effects:\n"
    "  - type: tool\n"
    "    name: dup\n"
    "    provider: shell\n"
    "  - type: tool\n"
    "    name: dup\n"
    "    provider: shell\n"
)))
CASES[-1]["name"] = "duplicate_effect_name_in_scope"


# --- Compile errors: structure / dispatch -------------------------------

add(doc(text="effects:\n  - name: x\n"))
CASES[-1]["name"] = "effect_missing_type"

add(doc(text="effects:\n  - type: bogus\n    name: x\n"))
CASES[-1]["name"] = "unsupported_effect_type"

add(doc(text="effects:\n  - type: tool\n    provider: shell\n"))
CASES[-1]["name"] = "tool_missing_name"

add(doc(text="effects:\n  - type: dynamic\n    effects: []\n"))
CASES[-1]["name"] = "dynamic_missing_name"

add(doc(text="effects:\n  - type: use\n    path: child.yml\n"))
CASES[-1]["name"] = "use_missing_name"

add(doc(text="effects:\n  - type: yield\n    template: x\n"))
CASES[-1]["name"] = "yield_missing_name"

add(doc(text="effects:\n  - type: reflector\n    effects: []\n"))
CASES[-1]["name"] = "reflector_missing_name"

add(doc(text=(
    "effects:\n"
    "  - type: tool\n"
    "    name: x\n"
    "    provider: shell\n"
    "    finally: []\n"
)))
CASES[-1]["name"] = "finally_not_allowed_on_tool"

# `resume:` (#590): cof-only behaviour (electricity has no --resume), but a
# document validates the same on both engines.
add({
    "name": "resume_on_dynamic_and_use",
    "files": {
        "doc.yml": (
            "effects:\n"
            "  - type: dynamic\n"
            "    name: session\n"
            "    resume: restart\n"
            "    effects:\n"
            "      - type: prompt\n"
            "        name: a\n"
            "        template: 'a'\n"
            "    finally:\n"
            "      - type: prompt\n"
            "        name: release\n"
            "        template: 'release'\n"
            "  - type: dynamic\n"
            "    name: plain\n"
            "    resume: continue\n"
            "    effects:\n"
            "      - type: prompt\n"
            "        name: b\n"
            "        template: 'b'\n"
            "  - type: use\n"
            "    name: sub\n"
            "    path: child.yml\n"
            "    resume: restart\n"
        ),
        "child.yml": "effects: []\n",
    },
    "entry": "doc.yml",
})

add(doc(text=(
    "effects:\n"
    "  - type: tool\n"
    "    name: x\n"
    "    provider: shell\n"
    "    resume: restart\n"
)))
CASES[-1]["name"] = "resume_not_allowed_on_tool"

add(doc(text=(
    "effects:\n"
    "  - type: loop\n"
    "    name: l\n"
    "    while: {mode: cel, expr: 'false'}\n"
    "    resume: restart\n"
    "    body:\n"
    "      - type: prompt\n"
    "        name: a\n"
    "        template: 'a'\n"
)))
CASES[-1]["name"] = "resume_not_allowed_on_loop"

add(doc(text=(
    "effects:\n"
    "  - type: dynamic\n"
    "    name: d\n"
    "    resume: again\n"
    "    effects:\n"
    "      - type: prompt\n"
    "        name: a\n"
    "        template: 'a'\n"
)))
CASES[-1]["name"] = "resume_invalid_value_on_dynamic"

add(doc(text=(
    "effects:\n"
    "  - type: dynamic\n"
    "    name: d\n"
    "    resume: [restart]\n"
    "    effects:\n"
    "      - type: prompt\n"
    "        name: a\n"
    "        template: 'a'\n"
)))
CASES[-1]["name"] = "resume_list_value_on_dynamic"

add({
    "name": "resume_invalid_value_on_use",
    "files": {
        "doc.yml": (
            "effects:\n"
            "  - type: use\n"
            "    name: sub\n"
            "    path: child.yml\n"
            "    resume: true\n"
        ),
        "child.yml": "effects: []\n",
    },
    "entry": "doc.yml",
})

add({
    "name": "resume_null_value_on_use",
    "files": {
        "doc.yml": (
            "effects:\n"
            "  - type: use\n"
            "    name: sub\n"
            "    path: child.yml\n"
            "    resume:\n"
        ),
        "child.yml": "effects: []\n",
    },
    "entry": "doc.yml",
})


# --- Compile errors: conditional/loop ------------------------------------

add(doc(text="effects:\n  - type: if\n    then: []\n"))
CASES[-1]["name"] = "conditional_missing_if"

add(doc(text=(
    "effects:\n"
    "  - type: if\n"
    "    if: {mode: cel}\n"
    "    then: []\n"
)))
CASES[-1]["name"] = "conditional_cel_missing_expr"

add(doc(text=(
    "effects:\n"
    "  - type: if\n"
    "    if: {mode: model}\n"
    "    then: []\n"
)))
CASES[-1]["name"] = "conditional_model_missing_template"

add(doc(text=(
    "effects:\n"
    "  - type: loop\n"
    "    name: bad\n"
    "    while: {mode: cel, expr: 'true'}\n"
    "    each: {in: input.items}\n"
    "    body: []\n"
)))
CASES[-1]["name"] = "loop_both_while_and_each"

add(doc(text=(
    "effects:\n"
    "  - type: loop\n"
    "    name: bad\n"
    "    body: []\n"
)))
CASES[-1]["name"] = "loop_neither_while_nor_each"

add(doc(text=(
    "effects:\n"
    "  - type: loop\n"
    "    each: {in: input.items}\n"
    "    collect: handle\n"
    "    body:\n"
    "      - type: prompt\n"
    "        name: handle\n"
    "        template: x\n"
)))
CASES[-1]["name"] = "loop_collect_needs_a_name"

add(doc(text=(
    "effects:\n"
    "  - type: loop\n"
    "    name: shots\n"
    "    flow: tree\n"
    "    each: {in: input.items}\n"
    "    body:\n"
    "      - type: prompt\n"
    "        name: handle\n"
    "        template: 'prev was {{prime.shots.prev.value}}'\n"
)))
CASES[-1]["name"] = "tree_loop_rejects_prev_reference"


# --- Compile errors: tool -------------------------------------------------

add(doc(text="effects:\n  - type: tool\n    name: x\n"))
CASES[-1]["name"] = "tool_missing_provider"

add(doc(text=(
    "effects:\n"
    "  - type: tool\n"
    "    name: x\n"
    "    provider: shell\n"
    "    params_json: {not: a string}\n"
)))
CASES[-1]["name"] = "tool_params_json_wrong_type"

add(doc(text=(
    "effects:\n"
    "  - type: tool\n"
    "    name: x\n"
    "    provider: shell\n"
    "    params:\n"
    "      allowed_commands: {from: 'input.cmds'}\n"
)))
CASES[-1]["name"] = "tool_security_sensitive_param_rejects_reference"


# --- Compile errors: use --------------------------------------------------

add(doc(text="effects:\n  - type: use\n    name: x\n"))
CASES[-1]["name"] = "use_requires_one_reference_field"

add(doc(text=(
    "effects:\n"
    "  - type: use\n"
    "    name: x\n"
    "    path: a.yml\n"
    "    inline: 'effects: []'\n"
)))
CASES[-1]["name"] = "use_multiple_reference_fields"

add(doc(text="effects:\n  - type: use\n    name: x\n    ref: some/library\n"))
CASES[-1]["name"] = "use_ref"


# --- Compile errors: yield -------------------------------------------------

add(doc(text=(
    "effects:\n"
    "  - type: yield\n"
    "    name: x\n"
    "    template: 'hi'\n"
    "    schema: {type: object}\n"
)))
CASES[-1]["name"] = "yield_forbidden_key"

add(doc(text="effects:\n  - type: yield\n    name: x\n"))
CASES[-1]["name"] = "yield_missing_template"


# --- Compile errors: prompt -------------------------------------------------

add(doc(text=(
    "effects:\n"
    "  - type: prompt\n"
    "    name: x\n"
    "    template: 'hi'\n"
    "    prompt_type: image\n"
)))
CASES[-1]["name"] = "prompt_image_type_rejected"

add(doc(text=(
    "effects:\n"
    "  - type: prompt\n"
    "    name: x\n"
    "    template: 'hi'\n"
    "    prompt_type: json\n"
)))
CASES[-1]["name"] = "prompt_json_requires_schema"

add(doc(text="effects:\n  - type: prompt\n    name: x\n"))
CASES[-1]["name"] = "prompt_missing_template_or_messages"


# --- Compile errors: templates --------------------------------------------

add(doc(text=(
    "effects:\n"
    "  - type: prompt\n"
    "    name: x\n"
    "    template: '{{#unclosed}}'\n"
)))
CASES[-1]["name"] = "malformed_template_is_rejected"


# --- Compile errors: state_ns ----------------------------------------------

add(doc(text=(
    "effects:\n"
    "  - type: if\n"
    "    if: {mode: cel, expr: 'state.bogus.x == 1'}\n"
    "    then: []\n"
)))
CASES[-1]["name"] = "cel_expr_rejects_unknown_namespace"

add(doc(text=(
    "effects:\n"
    "  - type: if\n"
    "    if: {mode: cel, expr: 'state.a =='}\n"
    "    then: []\n"
)))
CASES[-1]["name"] = "cel_expr_does_not_parse"

add(doc(text=(
    "effects:\n"
    "  - type: loop\n"
    "    name: it\n"
    "    each: {in: 'bogus'}\n"
    "    body: []\n"
)))
CASES[-1]["name"] = "each_in_path_rejects_bare_key"

add(doc(text=(
    "effects:\n"
    "  - type: tool\n"
    "    name: x\n"
    "    provider: shell\n"
    "    params:\n"
    "      n: {from: 'bogus'}\n"
)))
CASES[-1]["name"] = "from_reference_rejects_bare_key"

add({
    "name": "bare_input_ref_collides_with_declared_input",
    "files": {"doc.yml": (
        "interface:\n"
        "  inputs:\n"
        "    topic: {type: string}\n"
        "effects:\n"
        "  - type: prompt\n"
        "    name: x\n"
        "    template: 'about {{topic}}'\n"
    )},
    "entry": "doc.yml",
})

add(doc(text=(
    "effects:\n"
    "  - type: tool\n"
    "    name: x\n"
    "    provider: shell\n"
    "    params:\n"
    "      n: {from: 'state.topic'}\n"
)))
CASES[-1]["name"] = "from_reference_rejects_state_prefixed"

add(doc(text=(
    "effects:\n"
    "  - type: tool\n"
    "    name: x\n"
    "    provider: shell\n"
    "    params:\n"
    "      n: {from: ''}\n"
)))
CASES[-1]["name"] = "from_reference_rejects_empty"

add(doc(text=(
    "effects:\n"
    "  - type: use\n"
    "    name: sub\n"
    "    path: child.yml\n"
    "    inputs:\n"
    "      n: {from: 'bogus'}\n"
)))
CASES[-1]["files"]["child.yml"] = "effects: []\n"
CASES[-1]["name"] = "use_input_from_reference_rejects_bare_key"

add(doc(text=(
    "effects:\n"
    "  - type: loop\n"
    "    name: it\n"
    "    each: {in: 'state.input.items'}\n"
    "    body:\n"
    "      - type: prompt\n"
    "        name: handle\n"
    "        template: x\n"
)))
CASES[-1]["name"] = "each_in_path_rejects_state_prefixed"

add(doc(text=(
    "effects:\n"
    "  - type: loop\n"
    "    name: it\n"
    "    each: {in: ''}\n"
    "    body:\n"
    "      - type: prompt\n"
    "        name: handle\n"
    "        template: x\n"
)))
CASES[-1]["name"] = "each_in_path_rejects_empty"

add(doc(text=(
    "effects:\n"
    "  - type: loop\n"
    "    name: outer\n"
    "    each: {in: input.items, as: item}\n"
    "    body:\n"
    "      - type: if\n"
    "        if: {mode: cel, expr: 'state.bogus == 1'}\n"
    "        then: []\n"
)))
CASES[-1]["name"] = "cel_expr_unknown_namespace_lists_loop_bindings"

add(doc(text=(
    "effects:\n"
    "  - type: if\n"
    "    if: {mode: cel, expr: '   '}\n"
    "    then: []\n"
)))
CASES[-1]["name"] = "conditional_cel_whitespace_only_expression_is_empty"

add(doc(text=(
    "effects:\n"
    "  - type: if\n"
    "    if: {mode: cel, expr: '" + ("x" * 5000) + "'}\n"
    "    then: []\n"
)))
CASES[-1]["name"] = "cel_expression_too_long"


# --- Compile errors: structure / dispatch, more shapes ---------------------

add(doc(text="effects: not-a-list\n"))
CASES[-1]["name"] = "effects_must_be_a_list"

add(doc(text="effects:\n  - - not-a-mapping\n"))
CASES[-1]["name"] = "effect_must_be_a_mapping"

add(doc(text=(
    "effects:\n"
    "  - type: loop\n"
    "    name: it\n"
    "    each: not-a-mapping\n"
    "    body: []\n"
)))
CASES[-1]["name"] = "loop_each_must_be_a_mapping"

add(doc(text=(
    "effects:\n"
    "  - type: loop\n"
    "    name: it\n"
    "    while: {mode: model}\n"
    "    body: []\n"
)))
CASES[-1]["name"] = "loop_while_model_missing_template"

add(doc(text=(
    "effects:\n"
    "  - type: loop\n"
    "    name: poll\n"
    "    while: {mode: cel}\n"
    "    body: []\n"
)))
CASES[-1]["name"] = "loop_while_cel_missing_expr"

add(doc(text=(
    "effects:\n"
    "  - type: loop\n"
    "    name: poll\n"
    "    while: {mode: cel, expr: '   '}\n"
    "    body: []\n"
)))
CASES[-1]["name"] = "loop_while_cel_empty_expression_has_its_own_label"

add(doc(text=(
    "effects:\n"
    "  - type: loop\n"
    "    name: poll\n"
    "    while: {mode: cel, expr: 'state.a =='}\n"
    "    body: []\n"
)))
CASES[-1]["name"] = "loop_while_cel_parse_error_has_its_own_label"
CASES[-1]["error_modes"] = {"run_error": "location"}


# --- Compile errors: expect (tool/use) --------------------------------------

add(doc(text=(
    "effects:\n"
    "  - type: tool\n"
    "    name: x\n"
    "    provider: shell\n"
    "    expect: '   '\n"
)))
CASES[-1]["name"] = "expect_bare_string_empty"

add(doc(text=(
    "effects:\n"
    "  - type: tool\n"
    "    name: x\n"
    "    provider: shell\n"
    "    expect: {mode: cel}\n"
)))
CASES[-1]["name"] = "expect_cel_missing_expr"

add(doc(text=(
    "effects:\n"
    "  - type: tool\n"
    "    name: x\n"
    "    provider: shell\n"
    "    expect: {mode: model}\n"
)))
CASES[-1]["name"] = "expect_model_missing_template"

add(doc(text=(
    "effects:\n"
    "  - type: tool\n"
    "    name: x\n"
    "    provider: shell\n"
    "    expect: 1\n"
)))
CASES[-1]["name"] = "expect_invalid_shape"

add(doc(text=(
    "effects:\n"
    "  - type: tool\n"
    "    name: x\n"
    "    provider: shell\n"
    "    params: {command: ls}\n"
    "    expect:\n"
    "      mode: model\n"
    "      template: |\n"
    "        Is it ok?\n"
)))
CASES[-1]["name"] = "expect_model_template_keeps_trailing_newline"


# --- Compile errors: prompt (more shapes) -----------------------------------

add(doc(text="effects:\n  - type: prompt\n    template: x\n"))
CASES[-1]["name"] = "prompt_missing_name"

add(doc(text=(
    "effects:\n"
    "  - type: prompt\n"
    "    name: x\n"
    "    template: 123\n"
)))
CASES[-1]["name"] = "prompt_template_wrong_type"

add(doc(text=(
    "effects:\n"
    "  - type: yield\n"
    "    name: x\n"
    "    template: '   '\n"
)))
CASES[-1]["name"] = "yield_template_must_not_be_empty"


# --- Compile errors: templates (more fields) --------------------------------

add(doc(text=(
    "effects:\n"
    "  - type: tool\n"
    "    name: x\n"
    "    provider: shell\n"
    "    params_json: '{{#bad'\n"
)))
CASES[-1]["name"] = "malformed_params_json_template"

add(doc(text=(
    "effects:\n"
    "  - type: tool\n"
    "    name: x\n"
    "    provider: shell\n"
    "    prompt: '{{#bad'\n"
)))
CASES[-1]["name"] = "malformed_tool_prompt_template"

add(doc(text=(
    "effects:\n"
    "  - type: use\n"
    "    name: x\n"
    "    inline: '{{#bad'\n"
)))
CASES[-1]["name"] = "malformed_inline_template"

add(doc(text=(
    "effects:\n"
    "  - type: prompt\n"
    "    name: x\n"
    "    messages:\n"
    "      - role: user\n"
    "        content: '{{#bad'\n"
)))
CASES[-1]["name"] = "malformed_message_content_template"

add(doc(text=(
    "effects:\n"
    "  - type: prompt\n"
    "    name: x\n"
    "    template: hi\n"
    "    assets:\n"
    "      - kind: image\n"
    "        ref: '{{#bad'\n"
)))
CASES[-1]["name"] = "malformed_asset_ref_template"

add(doc(text=(
    "effects:\n"
    "  - type: if\n"
    "    if: {template: '{{#bad'}\n"
    "    then: []\n"
)))
CASES[-1]["name"] = "malformed_if_template"

add(doc(text=(
    "effects:\n"
    "  - type: loop\n"
    "    name: it\n"
    "    while: {template: '{{#bad'}\n"
    "    body: []\n"
)))
CASES[-1]["name"] = "malformed_while_template"

add(doc(text=(
    "effects:\n"
    "  - type: tool\n"
    "    name: x\n"
    "    provider: shell\n"
    "    expect: {mode: model, template: '{{#bad'}\n"
)))
CASES[-1]["name"] = "malformed_expect_template"


# --- Compile errors: outputs -------------------------------------------------

add(doc(text=(
    "effects:\n"
    "  - type: use\n"
    "    name: sub\n"
    "    path: child.yml\n"
    "    outputs: not-a-mapping\n"
)))
CASES[-1]["files"]["child.yml"] = "effects: []\n"
CASES[-1]["name"] = "outputs_must_be_a_mapping"

add(doc(text=(
    "effects:\n"
    "  - type: use\n"
    "    name: sub\n"
    "    path: child.yml\n"
    "    outputs:\n"
    "      result: ''\n"
)))
CASES[-1]["files"]["child.yml"] = "effects: []\n"
CASES[-1]["name"] = "outputs_entry_empty_string"

add(doc(text=(
    "effects:\n"
    "  - type: use\n"
    "    name: sub\n"
    "    path: child.yml\n"
    "    outputs:\n"
    "      result: {}\n"
)))
CASES[-1]["files"]["child.yml"] = "effects: []\n"
CASES[-1]["name"] = "outputs_entry_missing_path"

add(doc(text=(
    "effects:\n"
    "  - type: use\n"
    "    name: sub\n"
    "    path: child.yml\n"
    "    outputs:\n"
    "      result: 5\n"
)))
CASES[-1]["files"]["child.yml"] = "effects: []\n"
CASES[-1]["name"] = "outputs_entry_invalid_type"


# --- Compile errors: duplicate names / bare refs, more shapes --------------

add(doc(text=(
    "effects:\n"
    "  - type: tool\n"
    "    name: dup\n"
    "    provider: shell\n"
    "finally:\n"
    "  - type: tool\n"
    "    name: dup\n"
    "    provider: shell\n"
)))
CASES[-1]["name"] = "duplicate_name_between_body_and_finally"

add({
    "name": "bare_input_ref_in_finally",
    "files": {"doc.yml": (
        "interface:\n"
        "  inputs:\n"
        "    topic: {type: string}\n"
        "effects: []\n"
        "finally:\n"
        "  - type: prompt\n"
        "    name: x\n"
        "    template: 'about {{topic}}'\n"
    )},
    "entry": "doc.yml",
})

add({
    "name": "bare_input_ref_in_nested_params",
    "files": {"doc.yml": (
        "interface:\n"
        "  inputs:\n"
        "    topic: {type: string}\n"
        "effects:\n"
        "  - type: tool\n"
        "    name: x\n"
        "    provider: shell\n"
        "    params:\n"
        "      nested:\n"
        "        deep: 'about {{topic}}'\n"
    )},
    "entry": "doc.yml",
})


# --- #778: a declared input shadowed by an effect in scope compiles ---------

add({
    "name": "bare_input_ref_shadowed_by_effect_in_scope",
    "files": {"doc.yml": (
        "interface:\n"
        "  inputs:\n"
        "    x: {type: string}\n"
        "effects:\n"
        "  - type: tool\n"
        "    name: x\n"
        "    provider: shell\n"
        "    params: {command: 'echo hi'}\n"
        "  - type: tool\n"
        "    name: reader\n"
        "    provider: shell\n"
        "    params:\n"
        "      command: 'echo {{x.value}}'\n"
    )},
    "entry": "doc.yml",
})

add({
    "name": "bare_input_ref_shadowed_by_effect_in_unnamed_if",
    "files": {"doc.yml": (
        "interface:\n"
        "  inputs:\n"
        "    x: {type: string}\n"
        "effects:\n"
        "  - type: if\n"
        "    if: {mode: cel, expr: 'true'}\n"
        "    then:\n"
        "      - type: tool\n"
        "        name: x\n"
        "        provider: shell\n"
        "        params: {command: 'echo hi'}\n"
        "  - type: tool\n"
        "    name: reader\n"
        "    provider: shell\n"
        "    params:\n"
        "      command: 'echo {{x.value}}'\n"
    )},
    "entry": "doc.yml",
})


# --- Compile errors: Unknown flow value -------------------------------------

add(doc(text="effects: []\nflow: bogus\n"))
CASES[-1]["name"] = "unknown_flow_value"


# --- An explicit `null` name/template is "absent", not --
# --- "the wrong type" ---------------------------------------------

add(doc(text=(
    "effects:\n"
    "  - type: tool\n"
    "    name: null\n"
    "    provider: shell\n"
)))
CASES[-1]["name"] = "explicit_null_name_on_a_required_name_type"

add(doc(text=(
    "effects:\n"
    "  - type: if\n"
    "    name: null\n"
    "    if: {mode: cel, expr: 'true'}\n"
    "    then: []\n"
)))
CASES[-1]["name"] = "explicit_null_name_on_a_conditional_is_unnamed"

add(doc(text=(
    "effects:\n"
    "  - type: loop\n"
    "    name: null\n"
    "    each: {in: input.items}\n"
    "    body:\n"
    "      - type: prompt\n"
    "        name: handle\n"
    "        template: x\n"
)))
CASES[-1]["name"] = "explicit_null_name_on_a_loop_is_unnamed"

add(doc(text=(
    "effects:\n"
    "  - type: yield\n"
    "    name: x\n"
    "    template: null\n"
)))
CASES[-1]["name"] = "explicit_null_yield_template_must_have_template"


# --- `inline`'s syntax check runs against the raw, --------
# --- untrimmed text, so a leading blank line doesn't shift the --------
# --- "at line N" a malformed-template message carries -----------------

add(doc(text=(
    "effects:\n"
    "  - type: use\n"
    "    name: x\n"
    "    inline: \"\\n\\n{{#a}}\"\n"
)))
CASES[-1]["name"] = "inline_checked_against_the_untrimmed_text"


# --- Is-not-None coercions and integer saturation ----

add(doc(text=(
    "effects:\n"
    "  - type: tool\n"
    "    name: x\n"
    "    provider: shell\n"
    "    params: {command: ls}\n"
    "    timeout_ms: 0\n"
)))
CASES[-1]["name"] = "tool_timeout_ms_zero_is_kept_not_absent"

add(doc(text=(
    "effects:\n"
    "  - type: prompt\n"
    "    name: x\n"
    "    template: hi\n"
    "    timeout_ms: 0\n"
)))
CASES[-1]["name"] = "prompt_timeout_ms_zero_is_kept_not_absent"

add(doc(text=(
    "effects:\n"
    "  - type: dynamic\n"
    "    name: g\n"
    "    flow: tree\n"
    "    max_concurrency: 0\n"
    "    effects: []\n"
)))
CASES[-1]["name"] = "dynamic_max_concurrency_zero_is_kept_not_absent"


# --- Issue #564: `timeout_ms: {from: <path>, default: <int>}` ----------


def _timeout_case(name: str, effect_type: str, timeout_ms: str, *, loop: bool = False) -> None:
    body = (
        "    name: x\n    provider: shell\n    params: {command: ls}\n" if effect_type == "tool" else "    name: x\n    template: hi\n"
    )
    effect = f"  - type: {effect_type}\n{body}    timeout_ms: {timeout_ms}\n"
    if loop:
        effect = (
            "  - type: loop\n"
            "    name: each_job\n"
            "    each: {in: input.jobs, as: job}\n"
            "    body:\n"
            + "".join("  " + line + "\n" for line in effect.splitlines())
        )
    add(doc(text="effects:\n" + effect))
    CASES[-1]["name"] = name


for _type in ("tool", "prompt"):
    _timeout_case(f"{_type}_timeout_ms_from_state", _type, "{from: prime.spec.value.ms}")
    _timeout_case(
        f"{_type}_timeout_ms_from_state_trims_the_path_and_keeps_the_default",
        _type,
        "{from: '  input.ms  ', default: 3600000}",
    )
    _timeout_case(
        f"{_type}_timeout_ms_from_a_loop_binding", _type, "{from: job.ms, default: 5}", loop=True
    )
    for _label, _raw in (
        ("a_path_without_a_root", "{from: ms}"),
        ("a_state_prefixed_path", "{from: state.input.ms}"),
        ("an_empty_path", "{from: ''}"),
        ("a_non_string_path", "{from: 5}"),
        ("no_from", "{default: 5}"),
        ("an_extra_key", "{from: input.ms, other: 1}"),
        ("a_string_default", "{from: input.ms, default: '5000'}"),
        ("a_float_default", "{from: input.ms, default: 1.5}"),
        ("a_zero_default", "{from: input.ms, default: 0}"),
        ("a_negative_default", "{from: input.ms, default: -3}"),
        ("a_bool_default", "{from: input.ms, default: true}"),
        ("a_null_default", "{from: input.ms, default: null}"),
    ):
        _timeout_case(f"{_type}_timeout_ms_{_label}", _type, _raw)
    _timeout_case(f"{_type}_timeout_ms_binding_outside_its_loop", _type, "{from: job.ms}")


# --- Issue #578: `file: {from: <state path>}, within: <dir>` ---------


def _dispatch_file_case(name: str, effect: str, *, schema_error: bool = False) -> None:
    add(doc(text="effects:\n" + effect))
    CASES[-1]["name"] = name
    if schema_error:
        # The JSON-schema rejection is third-party text; only its location is pinned.
        CASES[-1]["error_modes"] = {
            "validate_errors": ["location_prefix"],
            "run_error": "location_prefix",
        }


_PROMPT_HEAD = "  - type: prompt\n    name: edit\n"

_dispatch_file_case(
    "prompt_template_file_from_state",
    _PROMPT_HEAD
    + "    template:\n      file: {from: prime.prep.value.prompt_file}\n"
    "      within: {from: input.work_dir}\n",
)
_dispatch_file_case(
    "prompt_template_file_from_state_with_a_literal_within_and_a_trimmed_path",
    _PROMPT_HEAD
    + "    template:\n      file: {from: '  input.prompt_file  '}\n      within: /srv/work\n",
)
_dispatch_file_case(
    "prompt_message_content_file_from_state",
    _PROMPT_HEAD
    + "    messages:\n"
    "      - {role: system, content: 'Be brief about {{input.topic}}.'}\n"
    "      - role: user\n"
    "        content:\n"
    "          file: {from: input.user_file}\n"
    "          within: {from: input.work_dir}\n",
)
_dispatch_file_case(
    "prompt_template_file_from_a_loop_binding",
    "  - type: loop\n    name: each_job\n    each: {in: input.jobs, as: job}\n    body:\n"
    "      - type: prompt\n        name: edit\n        template:\n"
    "          file: {from: job.path}\n          within: {from: input.work_dir}\n",
)
for _label, _template in (
    ("no_within", "{file: {from: input.f}}"),
    ("a_relative_within", "{file: {from: input.f}, within: relative/dir}"),
    ("a_within_with_a_template_tag", "{file: {from: input.f}, within: '/srv/{{x}}'}"),
    ("a_within_from_an_effect_output", "{file: {from: input.f}, within: {from: prime.prep.value}}"),
    ("a_within_from_a_nested_input", "{file: {from: input.f}, within: {from: input.a.b}}"),
    ("a_within_from_with_an_extra_key", "{file: {from: input.f}, within: {from: input.d, x: 1}}"),
    ("a_non_string_within", "{file: {from: input.f}, within: 5}"),
    ("an_empty_from", "{file: {from: ''}, within: {from: input.d}}"),
    ("a_non_string_from", "{file: {from: 5}, within: {from: input.d}}"),
    ("an_empty_file_mapping", "{file: {}, within: {from: input.d}}"),
    ("an_extra_key_in_file", "{file: {from: input.f, x: 1}, within: {from: input.d}}"),
    ("a_from_without_a_root", "{file: {from: bare}, within: {from: input.d}}"),
    ("a_state_prefixed_from", "{file: {from: state.input.f}, within: {from: input.d}}"),
    ("an_extra_top_level_key", "{file: {from: input.f}, within: {from: input.d}, x: 1}"),
):
    _dispatch_file_case(
        f"prompt_template_file_from_state_{_label}_is_a_check_error",
        _PROMPT_HEAD + f"    template: {_template}\n",
        schema_error=_label == "an_extra_top_level_key",
    )
_dispatch_file_case(
    "prompt_message_file_from_state_no_within_names_the_message",
    _PROMPT_HEAD
    + "    messages:\n      - {role: user, content: hi}\n"
    "      - role: user\n        content: {file: {from: input.f}}\n",
)
_dispatch_file_case(
    "yield_template_file_from_state_is_a_check_error",
    "  - type: yield\n    name: y\n    template:\n      file: {from: input.f}\n"
    "      within: {from: input.d}\n",
    schema_error=True,
)
add(doc(text=(
    "prompts:\n  p:\n    file: {from: input.f}\n    within: {from: input.d}\n"
    "effects:\n  - type: prompt\n    name: a\n    template: '{{> p}}'\n"
)))
CASES[-1]["name"] = "declared_prompt_file_from_state_is_a_check_error"
CASES[-1]["error_modes"] = {
    "validate_errors": ["location_prefix"],
    "run_error": "location_prefix",
}


# A reflector builds its planning prompt from the prompt's own text, so a plan
# prompt that reads its text from a file named in state would lose the file.
_REFLECTOR_HEAD = "  - type: reflector\n    name: r\n    effects:\n"
_PLAN_PROMPT_HEAD = "      - type: prompt\n        name: propose_steps\n"
_dispatch_file_case(
    "reflector_plan_prompt_template_file_from_state_is_a_check_error",
    _REFLECTOR_HEAD
    + _PLAN_PROMPT_HEAD
    + "        template:\n          file: {from: input.f}\n          within: {from: input.d}\n",
)
_dispatch_file_case(
    "reflector_plan_prompt_message_file_from_state_is_a_check_error",
    _REFLECTOR_HEAD
    + _PLAN_PROMPT_HEAD
    + "        messages:\n          - {role: system, content: plan}\n"
    "          - role: user\n            content:\n"
    "              file: {from: input.f}\n              within: {from: input.d}\n",
)
_dispatch_file_case(
    "reflector_other_prompt_file_from_state_is_allowed",
    _REFLECTOR_HEAD
    + _PLAN_PROMPT_HEAD
    + "        template: plan\n"
    + "      - type: prompt\n        name: other\n        template:\n"
    "          file: {from: input.f}\n          within: {from: input.d}\n",
)


# --- Issue #591: the agent tool's `params.prompt: {file: {from: ...}, within: ...}` ---

_AGENT_HEAD = "  - type: tool\n    name: implement\n    provider: agent\n"

_dispatch_file_case(
    "agent_prompt_file_from_state",
    _AGENT_HEAD
    + "    params:\n      prompt:\n        file: {from: prime.prep.value.prompt_file}\n"
    "        within: {from: input.work_dir}\n      cwd: {from: input.work_dir}\n",
)
_dispatch_file_case(
    "agent_prompt_file_with_a_literal_within_and_a_spelled_out_provider",
    "  - type: tool\n    name: implement\n    provider: ' Agent '\n"
    "    params:\n      prompt: {file: {from: input.prompt_file}, within: /srv/work}\n",
)
for _label, _prompt in (
    ("no_within", "{file: {from: input.f}}"),
    ("a_relative_within", "{file: {from: input.f}, within: relative/dir}"),
    ("a_within_with_a_template_tag", "{file: {from: input.f}, within: '/srv/{{x}}'}"),
    ("a_within_from_an_effect_output", "{file: {from: input.f}, within: {from: prime.prep.value}}"),
    ("an_extra_key", "{file: {from: input.f}, within: {from: input.d}, x: 1}"),
    ("a_from_without_a_root", "{file: {from: bare}, within: {from: input.d}}"),
):
    _dispatch_file_case(
        f"agent_prompt_file_{_label}_is_a_check_error",
        _AGENT_HEAD + f"    params:\n      prompt: {_prompt}\n",
    )
_dispatch_file_case(
    "agent_params_json_that_sets_the_prompt_file_form_is_a_check_error",
    _AGENT_HEAD
    + "    params_json: '{\"prompt\": {\"file\": {\"from\": \"input.f\"}, \"within\": \"/srv\"}}'\n",
)
_dispatch_file_case(
    "agent_params_json_that_replaces_a_prompt_file_is_a_check_error",
    _AGENT_HEAD
    + "    params:\n      prompt: {file: {from: input.f}, within: {from: input.d}}\n"
    "    params_json: '{\"prompt\": \"{{input.task}}\", \"model\": \"m\"}'\n",
)
_dispatch_file_case(
    "agent_params_json_may_set_the_other_params_next_to_a_prompt_file",
    _AGENT_HEAD
    + "    params:\n      prompt: {file: {from: input.f}, within: {from: input.d}}\n"
    "    params_json: '{\"engine\": \"claude_code\", \"model\": \"{{input.model}}\"}'\n",
)
_dispatch_file_case(
    "agent_params_json_that_is_not_json_before_rendering_is_not_checked",
    _AGENT_HEAD
    + "    params:\n      prompt: {file: {from: input.f}, within: {from: input.d}}\n"
    "    params_json: '{{{prime.plan.value}}}'\n",
)
_dispatch_file_case(
    "agent_params_json_string_prompt_without_a_prompt_file",
    _AGENT_HEAD + "    params_json: '{\"prompt\": \"{{input.task}}\"}'\n",
)
_dispatch_file_case(
    "another_provider_keeps_a_prompt_file_form_as_a_plain_param",
    "  - type: tool\n    name: t\n    provider: json\n"
    "    params:\n      mode: stringify\n      input: 1\n"
    "      prompt: {file: {from: input.f}, within: {from: input.d}}\n",
)


# --- Decision 2: {file:} prompt/yield sources, now that ---
# --- prompt_files::resolve_text_or_file is wired in ---------------------

add({
    "name": "prompt_template_from_file",
    "files": {
        "doc.yml": (
            "effects:\n"
            "  - type: prompt\n"
            "    name: greet\n"
            "    template: {file: template.txt}\n"
        ),
        "template.txt": "Hello, {{input.name}}!",
    },
    "entry": "doc.yml",
})

add({
    "name": "prompt_message_content_from_file",
    "files": {
        "doc.yml": (
            "effects:\n"
            "  - type: prompt\n"
            "    name: chat\n"
            "    messages:\n"
            "      - role: user\n"
            "        content: {file: msg.txt}\n"
        ),
        "msg.txt": "Hi {{input.name}}",
    },
    "entry": "doc.yml",
})

add({
    "name": "yield_template_from_file",
    "files": {
        "doc.yml": (
            "effects:\n"
            "  - type: yield\n"
            "    name: out\n"
            "    template: {file: yield.txt}\n"
        ),
        "yield.txt": "Value is {{input.n}}",
    },
    "entry": "doc.yml",
})

add(doc(text=(
    "effects:\n"
    "  - type: prompt\n"
    "    name: greet\n"
    "    template: {file: does-not-exist.txt}\n"
)))
CASES[-1]["name"] = "prompt_template_file_missing"


# --- Check order within a single effect -----------------------------------

add(doc(text=(
    "effects:\n"
    "  - type: tool\n"
    "    name: x\n"
    "    provider: shell\n"
    "    params:\n"
    "      allowed_commands: {from: 'bogus'}\n"
)))
CASES[-1]["name"] = "tool_param_leaves_checked_before_security_sensitive_reference"

add(doc(text=(
    "effects:\n"
    "  - type: tool\n"
    "    name: x\n"
    "    provider: shell\n"
    "    params:\n"
    "      a: '{{#bad'\n"
    "      allowed_commands: {from: 'input.c'}\n"
)))
CASES[-1]["name"] = "tool_param_leaves_checked_before_security_sensitive_literal"

add(doc(text=(
    "effects:\n"
    "  - type: use\n"
    "    name: x\n"
    "    path: child.yml\n"
    "    inputs:\n"
    "      a: {from: 'bogus'}\n"
    "      b: '{{#bad'\n"
)))
CASES[-1]["files"]["child.yml"] = "effects: []\n"
CASES[-1]["name"] = "use_inputs_templates_checked_before_references"


# --- Issue #415: validate_bare_input_refs runs --
# --- before declared prompts/composition -- matching -----------------
# --- compile_orchestration's own order (mod.rs) -- not just before a --
# --- single effect's own checks (above). `prompts:`/`{{> name}}` -----
# --- appear here only to give the *later* check something that would --
# --- otherwise fail first; testing composition itself is covered by --
# --- a separate corpus (generate_compiler_compose_corpus.py). ----------

add({
    "name": "bare_input_ref_checked_before_declared_prompts",
    "files": {"doc.yml": (
        "interface:\n"
        "  inputs:\n"
        "    topic: {type: string}\n"
        "prompts:\n"
        "  p: '{{#bad'\n"
        "effects:\n"
        "  - type: prompt\n"
        "    name: x\n"
        "    template: 'about {{topic}}'\n"
    )},
    "entry": "doc.yml",
})

add({
    "name": "bare_input_ref_checked_before_composition",
    "files": {"doc.yml": (
        "interface:\n"
        "  inputs:\n"
        "    topic: {type: string}\n"
        "effects:\n"
        "  - type: prompt\n"
        "    name: x\n"
        "    template: 'about {{topic}} {{> nope}}'\n"
    )},
    "entry": "doc.yml",
})


# --- Collect '' on an unnamed loop is not rejected --------------------------

add(doc(text=(
    "effects:\n"
    "  - type: loop\n"
    "    each: {in: input.items}\n"
    "    collect: ''\n"
    "    body:\n"
    "      - type: prompt\n"
    "        name: handle\n"
    "        template: x\n"
)))
CASES[-1]["name"] = "collect_empty_string_on_unnamed_loop_is_fine"

add(doc(text=(
    "effects:\n"
    "  - type: loop\n"
    "    each: {in: input.items}\n"
    "    collect: '   '\n"
    "    body:\n"
    "      - type: prompt\n"
    "        name: handle\n"
    "        template: x\n"
)))
CASES[-1]["name"] = "collect_whitespace_only_on_unnamed_loop_is_fine"


# --- Prompt/yield params/inputs are raw, never checked ---------------------

add(doc(text=(
    "effects:\n"
    "  - type: prompt\n"
    "    name: x\n"
    "    template: hi\n"
    "    inputs:\n"
    "      v: '{{#raw'\n"
    "      w: {from: 'bogus'}\n"
    "    params:\n"
    "      stop: ['{{']\n"
)))
CASES[-1]["name"] = "prompt_params_and_inputs_are_raw_values"

add(doc(text=(
    "effects:\n"
    "  - type: yield\n"
    "    name: x\n"
    "    template: hi\n"
    "    inputs:\n"
    "      v: '{{#raw'\n"
    "      w: {from: 'bogus'}\n"
)))
CASES[-1]["name"] = "yield_inputs_are_raw_values"

add(doc(text=(
    "effects:\n"
    "  - type: loop\n"
    "    name: it\n"
    "    each: {in: input.items, as: item}\n"
    "    body:\n"
    "      - type: prompt\n"
    "        name: handle\n"
    "        template: hi\n"
    "        inputs:\n"
    "          v: {from: 'item.x'}\n"
)))
CASES[-1]["name"] = "prompt_inputs_in_a_loop_body_are_not_reference_checked"


# --- A custom prime_template is Mustache-checked (issue #778) --------------

add(doc(text=(
    "effects:\n"
    "  - type: reflector\n"
    "    name: think\n"
    "    prime_template: 'Plan: {{#unclosed'\n"
    "    effects:\n"
    "      - type: prompt\n"
    "        name: propose_steps\n"
    "        template: x\n"
)))
CASES[-1]["name"] = "reflector_prime_template_malformed_mustache_is_refused"

# --- A custom prime_template's leftover str.format placeholder is refused --

add(doc(text=(
    "effects:\n"
    "  - type: reflector\n"
    "    name: think\n"
    "    prime_template: 'Plan {goal}'\n"
    "    effects:\n"
    "      - type: prompt\n"
    "        name: propose_steps\n"
    "        template: x\n"
)))
CASES[-1]["name"] = "reflector_prime_template_str_format_placeholder_is_refused"


# --- A reflector's inner scope is scope_child(scope, name) ----------------

add(doc(text=(
    "effects:\n"
    "  - type: reflector\n"
    "    name: think\n"
    "    effects:\n"
    "      - type: prompt\n"
    "        name: a\n"
    "        template: x\n"
    "      - type: prompt\n"
    "        name: a\n"
    "        template: y\n"
)))
CASES[-1]["name"] = "reflector_inner_duplicate_name_reports_the_inner_scope"


# --- Group references, checked against Circuitry --------------------------

add({
    "name": "concurrency_group_references_everywhere_an_effect_can_set_one",
    "files": {"doc.yml": (
        "runtime:\n"
        "  concurrency_groups:\n"
        "    io: 2\n"
        "effects:\n"
        "  - type: tool\n"
        "    name: fetch\n"
        "    provider: shell\n"
        "    params: {command: ls}\n"
        "    group: io\n"
        "  - type: loop\n"
        "    name: it\n"
        "    each: {in: input.items}\n"
        "    body:\n"
        "      - type: prompt\n"
        "        name: ask\n"
        "        template: x\n"
        "        group: llm\n"
        "  - type: if\n"
        "    if: {mode: cel, expr: 'true'}\n"
        "    then:\n"
        "      - type: prompt\n"
        "        name: ask2\n"
        "        template: x\n"
        "        group: \"it's\"\n"
        "  - type: reflector\n"
        "    name: think\n"
        "    effects:\n"
        "      - type: prompt\n"
        "        name: propose_steps\n"
        "        template: x\n"
        "        group: llm\n"
        "finally:\n"
        "  - type: prompt\n"
        "    name: cleanup\n"
        "    template: x\n"
        "    group: llm\n"
    )},
    "entry": "doc.yml",
})


# --- use cycles -------------------------------------------------------------

add({
    "name": "use_cycle_two_hop",
    "files": {
        "a.yml": "effects:\n  - type: use\n    name: s\n    path: b.yml\n",
        "b.yml": "effects:\n  - type: use\n    name: s\n    path: a.yml\n",
    },
    "entry": "a.yml",
})

add({
    "name": "use_acyclic_chain",
    "files": {
        "a.yml": "effects:\n  - type: use\n    name: s\n    path: b.yml\n",
        "b.yml": "effects: []\n",
    },
    "entry": "a.yml",
})

add({
    # Decision 1: a `use` cycle that loops back through the *entry*
    # document itself, entered from the a.yml side -- a three-hop
    # cycle, deliberately a different shape from `use_cycle_two_hop`'s
    # own two-hop one (issue #415: this case
    # used to be byte-for-byte identical to that one).
    "name": "use_cycle_through_entry_document_entered_from_a",
    "files": {
        "a.yml": "effects:\n  - type: use\n    name: s\n    path: b.yml\n",
        "b.yml": "effects:\n  - type: use\n    name: s\n    path: c.yml\n",
        "c.yml": "effects:\n  - type: use\n    name: s\n    path: a.yml\n",
    },
    "entry": "a.yml",
})

add({
    # Same three-hop cycle, entered from a different node -- the
    # cycle's own chain (and its rotation) differs by entry point.
    "name": "use_cycle_through_entry_document_entered_from_b",
    "files": {
        "a.yml": "effects:\n  - type: use\n    name: s\n    path: b.yml\n",
        "b.yml": "effects:\n  - type: use\n    name: s\n    path: c.yml\n",
        "c.yml": "effects:\n  - type: use\n    name: s\n    path: a.yml\n",
    },
    "entry": "b.yml",
})

add({
    "name": "use_cycle_document_uses_itself",
    "files": {
        "a.yml": "effects:\n  - type: use\n    name: s\n    path: a.yml\n",
    },
    "entry": "a.yml",
})

add({
    # Issue #415: `use_cycle_through_a_child_with_
    # a_duplicate_key` repeats the *same* value ("name: s" twice), so it
    # doesn't actually prove last-key-wins -- this case's duplicate
    # `path:` key has two *different* values, and the *later* one
    # points back into the cycle.
    "name": "use_cycle_through_a_childs_duplicate_path_key_last_value_rejoins_the_cycle",
    "files": {
        "entry.yml": "effects:\n  - type: use\n    name: s\n    path: a.yml\n",
        "a.yml": (
            "effects:\n"
            "  - type: use\n"
            "    name: s\n"
            "    path: nowhere.yml\n"
            "    path: entry.yml\n"
        ),
    },
    "entry": "entry.yml",
})

add({
    # Same duplicate key, reversed: the *earlier* value would rejoin
    # the cycle, but the *later* (winning) one points somewhere
    # unrelated -- the opposite outcome from the case above.
    "name": "use_cycle_through_a_childs_duplicate_path_key_last_value_leaves_the_cycle",
    "files": {
        "entry.yml": "effects:\n  - type: use\n    name: s\n    path: a.yml\n",
        "a.yml": (
            "effects:\n"
            "  - type: use\n"
            "    name: s\n"
            "    path: entry.yml\n"
            "    path: nowhere.yml\n"
        ),
    },
    "entry": "entry.yml",
})

add({
    # A duplicate key in a `use` *child* (never the entry
    # document, which Circuitry's main loader -- not
    # `core/cycle_check.py::load_orch`'s plain `yaml.safe_load` --
    # reads) must not hide a cycle through it.
    "name": "use_cycle_through_a_child_with_a_duplicate_key",
    "files": {
        "entry.yml": "effects:\n  - type: use\n    name: s\n    path: a.yml\n",
        "a.yml": (
            "effects:\n"
            "  - type: use\n"
            "    name: s\n"
            "    name: s\n"
            "    path: b.yml\n"
        ),
        "b.yml": "effects:\n  - type: use\n    name: s\n    path: a.yml\n",
    },
    "entry": "entry.yml",
})


# --- `mode: decision` on `if` and `while` (#1000) ---------------------------

def decision_doc(name: str, condition: str, *, loop: bool = False, head: str = "") -> None:
    effect = (
        f"  - type: loop\n    name: fix\n    while: {condition}\n"
        "    body: [{type: yield, name: step, template: x}]\n"
        if loop
        else f"  - type: if\n    name: gate\n    if: {condition}\n    then: []\n"
    )
    add(doc(text=f"{head}effects:\n{effect}"))
    CASES[-1]["name"] = name


decision_doc(
    "if_decision",
    "{mode: decision, model: ' jev-latest ', question: 'Is {{input.a}} it?', threshold: 0.7, "
    "state: {text: '{{input.b}}', all: {from: input.c, default: 1, as: json}, n: [1, null]}, "
    "criteria: {false: 'It is not', true: 'It is {{input.a}}'}}",
)
decision_doc(
    "while_decision_with_defaults",
    "{mode: Decision, model: m, question: q, state: {from: iter.index}, criteria: null, "
    "threshold: null}",
    loop=True,
)
decision_doc("if_decision_empty_criteria", "{mode: decision, model: m, question: q, state: '', criteria: {}}")
decision_doc(
    "while_decision_empty_list_criteria",
    "{mode: decision, model: m, question: q, state: x, criteria: []}",
    loop=True,
)
for name, threshold in {
    "at_its_ends": "1", "nan": ".nan", "inf": ".inf", "over_one": "1.01", "below_zero": "-1",
    "text": "'0.7'", "boolean": "true", "list": "[0.9]",
}.items():
    decision_doc(
        f"while_decision_threshold_{name}",
        f"{{mode: decision, model: m, question: q, state: x, threshold: {threshold}}}",
        loop=True,
    )
decision_doc("if_decision_blank_model", "{mode: decision, model: ' ', question: q, state: x}")
decision_doc("if_decision_null_state", "{mode: decision, model: m, question: q, state: null}")
decision_doc(
    "while_decision_with_a_key_of_cel",
    "{mode: decision, model: m, question: q, state: x, strict: false}",
    loop=True,
)
decision_doc("while_cel_with_a_key_of_decision", "{mode: cel, expr: 'true', state: null}", loop=True)
decision_doc(
    "if_decision_partial_in_question", "{mode: decision, model: m, question: '{{> x}}', state: x}"
)
decision_doc(
    "if_decision_partial_in_state", "{mode: decision, model: m, question: q, state: [{a: '{{> x}}'}]}"
)
decision_doc(
    "if_decision_malformed_criteria",
    "{mode: decision, model: m, question: q, state: x, criteria: {true: '{{bad'}}",
)
decision_doc(
    "if_decision_criteria_repeats_a_key",
    "{mode: decision, model: m, question: q, state: x, criteria: {true: a, 'true': b}}",
)
decision_doc(
    "if_decision_criteria_reference",
    "{mode: decision, model: m, question: q, state: x, criteria: {from: input.x}}",
)
decision_doc(
    "while_decision_reference_root",
    "{mode: decision, model: m, question: q, state: {from: nowhere.x}}",
    loop=True,
)
decision_doc(
    "if_decision_reference_as",
    "{mode: decision, model: m, question: q, state: {from: input.x, as: yaml}}",
)
for field, condition in {
    "question": "{mode: decision, model: m, question: 'Is {{a}}?', state: x}",
    "state": "{mode: decision, model: m, question: q, state: {k: ['{{a}}']}}",
    "criteria": "{mode: decision, model: m, question: q, state: x, criteria: {true: '{{a}}'}}",
}.items():
    decision_doc(
        f"if_decision_bare_input_name_in_{field}",
        condition,
        head="interface: {inputs: {a: {type: string}}}\n",
    )
decision_doc(
    "while_decision_bare_input_name_in_state",
    "{mode: decision, model: m, question: q, state: '{{a}}'}",
    loop=True,
    head="interface: {inputs: {a: {type: string}}}\n",
)


def main() -> int:
    results = [run_case(case) for case in CASES]
    text = render_corpus(results)
    return write_or_check(OUTPUT, text, check="--check" in sys.argv[1:])


if __name__ == "__main__":
    raise SystemExit(main())
