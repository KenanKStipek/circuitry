"""A document for each kind of problem and what ``cof`` says about it: for
``test_problems.py`` and for ``electricity/scripts/generate_problem_corpus.py``,
which compares both engines over them (#1024)."""

from __future__ import annotations

import json

STEP = "  - {type: yield, name: look, template: x}\n"
TREE = (
    "      - type: dynamic\n        name: t\n        flow: tree\n        effects:\n"
    "        - {type: yield, name: look, template: x}\n"
    "        - {type: yield, name: a, template: '{{prime.t.look.value}}'}\n"
)
INPUT = "interface: {inputs: {topic: {type: string}}}\n"


ASK = "{type: tool, name: go, provider: ask, params: {question: Go on?}}\n"


def file_name(text: str) -> str:
    return "doc.json" if text.lstrip("\ufeff").startswith("{") else "doc.yml"


def tool(provider: str, params: str) -> str:
    return f"effects:\n  - {{type: tool, name: a, provider: {provider}, params: {{{params}}}}}\n"


def cel(expr: str) -> str:
    return f"  - {{type: if, if: {{mode: cel, expr: {json.dumps(expr)}}}, then: [{STEP.strip()[2:]}]}}\n"


#: The document, then the code, the document path and the text of the place of
#: its one problem, and the text its fix puts there (``None``: it has no fix).
CASES: dict[str, tuple[str, str, str, str | None, str | None]] = {
    "near miss of a key": (
        "effects:\n  - {type: yield, name: a, 'templte': x, template: y}\n".replace(", template: y", ""),
        "unknown-key", "effects[0].templte", "'templte'", "template",
    ),
    "near miss of a key that is there": (
        "effects:\n  - {type: tool, name: a, provider: json, providr: x}\n",
        "unknown-key", "effects[0].providr", "providr", None,
    ),
    "old name": ("label: x\neffects:\n" + STEP, "renamed-key", "label", "label", "name"),
    "old type": (
        "effects:\n" + cel("true").replace("type: if", 'type: "conditional"'),
        "deprecated", "effects[0].type", "type", "if",
    ),
    "old flow": ("flow: cot\neffects:\n" + STEP, "deprecated", "flow", "flow", "chain"),
    "old name of a tool": (
        "effects:\n  - type: tool\n    name: a\n    provider: postgres  # was\n    params:\n      # one\n      sql: SELECT 1\n",
        "deprecated", "effects[0].provider", "provider",
        "sql  # was\n    params:\n      # one\n      kind: postgres\n      sql: SELECT 1".removesuffix("sql: SELECT 1"),
    ),
    "old name of a tool, after its params": (
        "effects:\n  - {type: tool, name: a, params: {sql: SELECT 1}, provider: 'Postgres'}\n",
        "deprecated", "effects[0].provider", "provider", "kind: postgres, sql: SELECT 1}, provider: 'sql",
    ),
    "old name of a tool in JSON": (
        json.dumps({"effects": [{"type": "tool", "name": "a", "provider": "postgres", "params": {"sql": "SELECT 1"}}]}),
        "deprecated", "effects[0].provider", '"provider"', 'sql", "params": {"kind": "postgres", ',
    ),
    "old name of a tool, whose statement is read in another way": (
        tool("postgres", "sql: SELECT 5 %% 2"), "deprecated", "effects[0].provider", "provider", None,
    ),
    "old name of a tool, whose params are somewhere else": (
        "x: &p {sql: SELECT 1}\neffects:\n  - {type: tool, name: a, provider: postgres, params: *p}\n",
        "deprecated", "effects[0].provider", "provider", None,
    ),
    "values that don't go together": (
        tool("sql", "kind: mssql, sql: SELECT 1, read_only: true"),
        "conflicting-keys", "effects[0].params.read_only", "read_only", None,
    ),
    "a mode that a kind doesn't have": (
        tool("sql", "kind: clickhouse, mode: transaction, statements: [{sql: SELECT 1}]"),
        "conflicting-keys", "effects[0].params.mode", "mode", None,
    ),
    "a path for a server": (
        tool("sql", "kind: mysql, path: a.db, sql: SELECT 1"),
        "no-effect", "effects[0].params.path", "path", None,
    ),
    "an address in the document": (
        tool("sql", "kind: mysql, url: a, sql: SELECT 1"),
        "wrong-type", "effects[0].params.url", "a", None,
    ),
    "input without its namespace": (
        INPUT + "effects:\n" + cel("topic == 'topic'"),
        "unknown-state-path", "effects[0].if.expr", "\"topic == 'topic'\"", "state.input.topic",
    ),
    "missing state": (
        "effects:\n" + cel("size(input.list) > 0"),
        "unknown-state-path", "effects[0].if.expr", '"size(input.list) > 0"', "state.input",
    ),
    "near miss of a namespace": (
        "effects:\n" + cel("state.prme.look.value"),
        "unknown-state-path", "effects[0].if.expr", '"state.prme.look.value"', "state.prime",
    ),
    "a step's name": (
        "effects:\n" + STEP + cel("look.value == 'x'").replace("name: look", "name: b"),
        "unknown-state-path", "effects[1].if.expr", "\"look.value == 'x'\"", "state.prime.look",
    ),
    "a step, not its value": (
        "effects:\n" + STEP + cel("look == 'x'").replace("name: look", "name: b"),
        "unknown-state-path", "effects[1].if.expr", "\"look == 'x'\"", None,
    ),
    "a name in two places": (
        INPUT + "effects:\n" + cel("topic == 'a' || topic == 'b'"),
        "unknown-state-path", "effects[0].if.expr", "\"topic == 'a' || topic == 'b'\"", None,
    ),
    "a name nobody knows": (
        "effects:\n" + cel("colour == 'a'"),
        "unknown-state-path", "effects[0].if.expr", "\"colour == 'a'\"", None,
    ),
    "state outside CEL": (
        "effects:\n  - {type: loop, each: {in: state.input.rows}, body: [" + STEP.strip()[2:] + "]}\n",
        "unknown-state-path", "effects[0].each.in", "state.input.rows", "input.rows",
    ),
    "a bare reference": (
        INPUT + "effects:\n  - {type: tool, name: a, provider: json, params: {input: {from: topic}}}\n",
        "unknown-state-path", "effects[0].params.input.from", "topic", "input.topic",
    ),
    "bare input": (
        INPUT + "effects:\n  - type: yield\n    name: a\n    template: |\n      Über\n      {{topic}}\n",
        "bare-input", "effects[0].template", "|\n      Über\n      {{topic}}", "input.topic",
    ),
    "bare input in a section": (
        INPUT + "effects:\n  - {type: yield, name: a, template: '{{#topic}}x{{/topic}}'}\n",
        "bare-input", "effects[0].template", "'{{#topic}}x{{/topic}}'", None,
    ),
    "duplicate name": (
        "effects:\n" + STEP + STEP,
        "duplicate-name", "effects[1].name", "look", None,
    ),
    "no type": ("effects:\n  - {name: a}\n", "missing-key", "effects[0]", "{name: a}", None),
    "a type there isn't": (
        "effects:\n  - {type: answer, name: a, template: x}\n",
        "unknown-type", "effects[0].type", "answer", None,
    ),
    "malformed template": (
        "effects:\n  - {type: tool, name: a, provider: json, params: {b: ['{{x']}}\n",
        "template-syntax", "effects[0].params.b[0]", "'{{x'", None,
    ),
    "malformed expression": (
        "effects:\n" + cel("1 +"), "cel-syntax", "effects[0].if.expr", '"1 +"', None,
    ),
    "duplicate key": ("name: a\nname: b\neffects:\n" + STEP, "duplicate-key", "", "", None),
    "no YAML": ("effects: [1\n", "yaml-syntax", "", "", None),
    "empty": ("\n", "empty-document", "", None, None),
    "a group nobody set": (
        "effects:\n  - {type: tool, name: a, provider: json, group: g, params: {input: x}}\n",
        "unknown-group", "effects[0].group", "group", None,
    ),
    "a prompt nobody declared": (
        "effects:\n  - {type: yield, name: a, template: '{{> b}}'}\n",
        "prompt-reference", "effects[0]", "{type: yield, name: a, template: '{{> b}}'}", None,
    ),
    "a file that isn't there": (
        "effects:\n  - {type: yield, name: a, template: {file: no.md}}\n",
        "prompt-file", "effects[0].template", "{file: no.md}", None,
    ),
    "a key of an alias": (
        "shared: &s {on_eror: skip}\neffects:\n  - {type: dynamic, name: a, <<: *s, effects: []}\n",
        "unknown-key", "effects[0].on_eror", "<<: *s", None,
    ),
    "a key the schema has no place for": (
        "effects:\n  - {type: loop, name: a, while: {mode: cel, expr: 'true', exprr: x}, body: [" + STEP.strip()[2:] + "]}\n",
        "unknown-key", "effects[0].while.exprr", "exprr", None,
    ),
    "a key in capitals, under `steps`": (
        "steps:\n  - {type: yield, name: a, Template: x}\n",
        "unknown-key", "steps[0].Template", "Template", "template",
    ),
    "two documents to use": (
        "effects:\n  - {type: use, name: a, path: a.yml, inline: x}\n",
        "conflicting-keys", "effects[0]", "{type: use, name: a, path: a.yml, inline: x}", None,
    ),
    "a name in the library beside a path": (
        "effects:\n  - {type: use, name: a, ref: utilities/critique, path: a.yml}\n",
        "conflicting-keys", "effects[0]", "{type: use, name: a, ref: utilities/critique, path: a.yml}", None,
    ),
    "a mistake beside a name in the library": (
        "effects:\n  - {type: use, name: a, ref: utilities/critique, input: {}}\n",
        "unknown-key", "effects[0].input", "input", "inputs",
    ),
    "a schema that is none": (
        "effects:\n  - {type: prompt, name: a, template: x, prompt_type: json, schema: {type: 5}}\n",
        "invalid-schema", "effects[0].schema", "{type: 5}", None,
    ),
    "a secret in the wrong place": (
        "effects:\n  - {type: tool, name: a, provider: shell, params: {env: {secret: k}}}\n",
        "secret-reference", "effects[0].params.env", "{secret: k}", None,
    ),
    "a key that belongs to a dynamic": (
        "effects:\n  - {type: yield, name: a, template: x, finally: []}\n",
        "unknown-key", "effects[0].finally", "finally", None,
    ),
    "a loop's own value": (
        ("effects:\n  - type: loop\n    each: {in: input.rows, as: row}\n    body:\n"
         "      - {type: if, if: {mode: cel, expr: 'row.size > 1'}, then: []}\n"),
        "unknown-state-path", "effects[0].body[0].if.expr", "'row.size > 1'", "state.row",
    ),
    "a near miss of a loop's own value": (
        ("effects:\n  - type: loop\n    each: {in: input.rows, as: customer}\n    body:\n"
         "      - {type: tool, name: a, provider: json, params: {x: {from: custmer.name}}}\n"),
        "unknown-state-path", "effects[0].body[0].params.x.from", "custmer.name", None,
    ),
    "an input nobody declared, in a loop over its items": (
        "effects:\n  - type: loop\n    each: {in: input.items}\n    body:\n    " + cel("size(state.items) > 3"),
        "unknown-state-path", "effects[0].body[0].if.expr", '"size(state.items) > 3"', None,
    ),
    "a reference to a list nobody declared, in a loop over its items": (
        ("effects:\n  - type: loop\n    each: {in: input.customers, as: customer}\n    body:\n"
         "      - {type: tool, name: a, provider: json, params: {x: {from: customers}}}\n"),
        "unknown-state-path", "effects[0].body[0].params.x.from", "customers", None,
    ),
    "a loop over a list nobody declared, in a loop over its items": (
        ("effects:\n  - type: loop\n    each: {in: input.items}\n    body:\n"
         "      - {type: loop, each: {in: items, as: other}, body: [" + STEP.strip()[2:] + "]}\n"),
        "unknown-state-path", "effects[0].body[0].each.in", "items", None,
    ),
    "a name close to `value`, where a step's own value is one": (
        ("effects:\n  - {type: tool, name: a, provider: json, params: {text: x}, "
         "expect: 'size(values) > 2'}\n"),
        "unknown-state-path", "effects[0].expect", "'size(values) > 2'", None,
    ),
    "bare input that a loop binds too": (
        INPUT + ("effects:\n  - type: loop\n    each: {in: input.rows, as: topic}\n    body:\n"
                 "      - {type: yield, name: a, template: '{{topic}}'}\n"),
        "bare-input", "effects[0].body[0].template", "'{{topic}}'", None,
    ),
    "bare input in a loop that binds another name": (
        INPUT + ("effects:\n  - type: loop\n    each: {in: input.rows}\n    body:\n"
                 "      - {type: yield, name: a, template: '{{topic}}'}\n"),
        "bare-input", "effects[0].body[0].template", "'{{topic}}'", "input.topic",
    ),
    "a near miss of a root": (
        "effects:\n" + cel("stat.prime.look.value == 1"),
        "unknown-state-path", "effects[0].if.expr", '"stat.prime.look.value == 1"', "state",
    ),
    "an expression with an escape": (
        INPUT + "effects:\n" + cel('topic == "a"'),
        "unknown-state-path", "effects[0].if.expr", '"topic == \\"a\\""', "state.input.topic",
    ),
    "a step in a step": (
        "effects:\n  - {type: dynamic, name: outer, effects: [" + STEP.strip()[2:] + "]}\n"
        + cel("look.value == 'x'").replace("name: look", "name: b"),
        "unknown-state-path", "effects[1].if.expr", "\"look.value == 'x'\"", None,
    ),
    "a step of a loop, after the loop": (
        "effects:\n  - {type: loop, name: l, each: {in: input.items}, body: [" + STEP.strip()[2:] + "]}\n"
        "  - {type: yield, name: a, template: '{{prime.l.look.value}}'}\n",
        "loop-reference", "effects[1]", "{type: yield, name: a, template: '{{prime.l.look.value}}'}", None,
    ),
    "a step of a group, without the group": (
        "effects:\n  - {type: dynamic, name: g, effects: [" + STEP.strip()[2:] + "]}\n"
        "  - {type: yield, name: a, template: '{{prime.look.value}}'}\n",
        "unknown-state-path", "effects[1]", "{type: yield, name: a, template: '{{prime.look.value}}'}", None,
    ),
    "a step in another branch": (
        "flow: tree\neffects:\n" + STEP + "  - {type: yield, name: a, template: '{{prime.look.value}}'}\n",
        "sibling-reference", "effects[1]", "{type: yield, name: a, template: '{{prime.look.value}}'}", None,
    ),
    "a step in another branch, in a loop without a name": (
        "effects:\n  - type: loop\n    each: {in: input.items}\n    body:\n" + TREE,
        "sibling-reference", "effects[0].body[0].effects[1]",
        "{type: yield, name: a, template: '{{prime.t.look.value}}'}", None,
    ),
    "a step in another branch, in a loop with a name": (
        "effects:\n  - type: loop\n    name: l\n    each: {in: input.items}\n    body:\n" + TREE,
        "sibling-reference", "effects[0].body[0].effects[1]",
        "{type: yield, name: a, template: '{{prime.t.look.value}}'}", None,
    ),
    "a step in another branch, in two loops": (
        "effects:\n  - type: loop\n    each: {in: input.items}\n    body:\n"
        "    - type: loop\n      name: l\n      each: {in: input.items}\n      body:\n" + TREE,
        "sibling-reference", "effects[0].body[0].body[0].effects[1]",
        "{type: yield, name: a, template: '{{prime.t.look.value}}'}", None,
    ),
    "a step in another branch, in a loop with branches": (
        "effects:\n  - type: loop\n    each: {in: input.items}\n    body:\n"
        "    - type: loop\n      flow: tree\n      each: {in: input.items}\n      body:\n" + TREE,
        "sibling-reference", "effects[0].body[0].body[0].effects[1]",
        "{type: yield, name: a, template: '{{prime.t.look.value}}'}", None,
    ),
    "an input that isn't declared": (
        INPUT + "effects:\n  - {type: yield, name: a, template: 'ü {{input.topc}} {{input.topic}}'}\n",
        "unknown-state-path", "effects[0].template", "'ü {{input.topc}} {{input.topic}}'", "input.topic",
    ),
    "an input that isn't declared, in a section": (
        INPUT + "effects:\n  - {type: yield, name: a, template: '{{#input.topc}}x{{/input.topc}}'}\n",
        "unknown-state-path", "effects[0].template", "'{{#input.topc}}x{{/input.topc}}'", None,
    ),
    "an input that isn't declared, in a from": (
        INPUT + "effects:\n  - {type: tool, name: a, provider: json, params: {mode: stringify, input: {from: input.topc}}}\n",
        "unknown-state-path", "effects[0].params.input.from", "input.topc", "input.topic",
    ),
    "an input that isn't declared, in a timeout": (
        INPUT + "effects:\n  - {type: tool, name: a, provider: json, params: {input: x}, timeout_ms: {from: input.topc, default: 9}}\n",
        "unknown-state-path", "effects[0].timeout_ms.from", "input.topc", "input.topic",
    ),
    "an input that isn't declared, in a prompt's file": (
        INPUT + "effects:\n  - {type: prompt, name: a, template: {file: {from: input.topc}, within: /srv/prompts}}\n",
        "unknown-state-path", "effects[0].template.file.from", "input.topc", "input.topic",
    ),
    "an input that isn't declared, in the folder of a prompt's file": (
        INPUT + "effects:\n  - {type: prompt, name: a, template: {file: {from: input.topic}, within: {from: input.topc}}}\n",
        "unknown-state-path", "effects[0].template.within.from", "input.topc", "input.topic",
    ),
    "an input that isn't declared, beside a file in a parameter called from": (
        INPUT + "effects:\n  - {type: tool, name: a, provider: diff_patch, params: {from: input.txt, from_path: true, to: '{{input.topc}}'}}\n",
        "unknown-state-path", "effects[0].params.to", "'{{input.topc}}'", "input.topic",
    ),
    "an input that isn't declared, beside an object for a child": (
        INPUT + "effects:\n  - {type: use, name: a, inline: 'effects: []', inputs: {mail: {from: input.txt, to: '{{input.txt}}'}, topic: {from: input.topc}}}\n",
        "unknown-state-path", "effects[0].inputs.topic.from", "input.topc", "input.topic",
    ),
    "an input that isn't declared, in a prompt": (
        INPUT + "prompts: {intro: 'On {{input.topc}}'}\neffects:\n  - {type: yield, name: a, template: '{{> intro}}'}\n",
        "unknown-state-path", "prompts.intro", "'On {{input.topc}}'", "input.topic",
    ),
    "a step that isn't there": (
        "effects:\n" + STEP + "  - {type: yield, name: a, template: '{{prime.lok.value}}'}\n",
        "unknown-state-path", "effects[1].template", "'{{prime.lok.value}}'", "prime.look",
    ),
    "a step that isn't there, close to two": (
        ("effects:\n  - {type: yield, name: draft_1, template: x}\n  - {type: yield, name: draft_2, template: x}\n"
        "  - {type: yield, name: a, template: '{{prime.draft_3.value}}'}\n"),
        "unknown-state-path", "effects[2].template", "'{{prime.draft_3.value}}'", None,
    ),
    "a step that runs later": (
        "effects:\n  - {type: yield, name: a, template: '{{prime.look.value}}'}\n" + STEP,
        "unknown-state-path", "effects[0].template", "'{{prime.look.value}}'", None,
    ),
    "a step that runs later, with the state of the run before": (
        "runtime: {persistence: {enabled: true}}\neffects:\n  - {type: yield, name: a, template: '{{prime.look.value}} {{prime.lok.value}}'}\n" + STEP,
        "unknown-state-path", "effects[0].template", "'{{prime.look.value}} {{prime.lok.value}}'", None,
    ),
    "state in a template": (
        INPUT + "effects:\n  - {type: yield, name: a, template: 'On {{state.input.topic}}'}\n",
        "unknown-state-path", "effects[0].template", "'On {{state.input.topic}}'", "input.topic",
    ),
    "state in a template, and no namespace": (
        "effects:\n  - {type: yield, name: a, template: '{{state.topic}}'}\n",
        "unknown-state-path", "effects[0].template", "'{{state.topic}}'", None,
    ),
    "a step that isn't there, beside an item called state": (
        "effects:\n  - {type: loop, each: {in: input.rows, as: state}, body: [{type: yield, name: a, template: '{{state.input.x}} {{prime.nope}}'}]}\n",
        "unknown-state-path", "effects[0].body[0].template", "'{{state.input.x}} {{prime.nope}}'", None,
    ),
    "a step that isn't there, beside a default that is not rendered": (
        "effects:\n  - {type: tool, name: a, provider: json, params: {mode: stringify, input: {from: prime.nope, default: '{{prime.no}}'}}}\n",
        "unknown-state-path", "effects[0].params.input.from", "prime.nope", None,
    ),
    "a whole step": (
        "effects:\n" + STEP + "  - {type: yield, name: a, template: 'ü {{look}} {{look.value}}'}\n",
        "whole-step", "effects[1].template", "'ü {{look}} {{look.value}}'", "look.value",
    ),
    "a whole step, twice in a text": (
        "effects:\n" + STEP + "  - {type: yield, name: a, template: '{{prime.look}} {{{prime.look}}}'}\n",
        "whole-step", "effects[1].template", "'{{prime.look}} {{{prime.look}}}'", None,
    ),
    "a whole step, in a parameter": (
        "effects:\n" + STEP + "  - {type: tool, name: a, provider: json, params: {mode: parse, input: '{{&prime.look}}'}}\n",
        "whole-step", "effects[1].params.input", "'{{&prime.look}}'", "prime.look.value",
    ),
    "a question in a loop without a name": (
        "effects:\n  - type: loop\n    while: {mode: cel, expr: 'true'}\n    max_iterations: 2\n    body:\n"
        "      - type: dynamic\n        name: page\n        effects:\n          - " + ASK,
        "asks-again", "effects[0].type", "type", None,
    ),
    "near miss of a type": (
        "effects:\n  - {type: promt, name: a, template: x}\n",
        "unknown-type", "effects[0].type", "promt", "prompt",
    ),
    "near miss of a flow": (
        "flow: chian\neffects:\n" + STEP, "invalid-value", "flow", "chian", "chain",
    ),
    "a flow close to two": (
        "flow: ot\neffects:\n" + STEP, "invalid-value", "flow", "ot", None,
    ),
    "near miss of a value, in capitals": (
        "effects:\n  - {type: tool, name: a, provider: json, params: {input: x}, on_error: Skip}\n",
        "invalid-value", "effects[0].on_error", "Skip", "skip",
    ),
    "near miss of a mode": (
        "effects:\n" + cel("true").replace("mode: cel", "mode: cell"),
        "invalid-value", "effects[0].if.mode", "cell", "cel",
    ),
    "near miss of a mode in an expect": (
        "effects:\n  - {type: tool, name: a, provider: json, params: {input: x}, expect: {mode: ce, expr: 'true'}}\n",
        "invalid-value", "effects[0].expect.mode", "ce", "cel",
    ),
    "near miss of an input's type": (
        "interface: {inputs: {n: {type: strng}}}\neffects:\n" + STEP,
        "invalid-value", "interface.inputs.n.type", "type", "string",
    ),
    "near miss of a key that is needed": (
        "effects:\n  - {type: loop, name: l, each: {in: input.x}, bdy: [" + STEP.strip()[2:] + "]}\n",
        "unknown-key", "effects[0].bdy", "bdy", "body",
    ),
    "near miss of one of two keys": (
        "effects:\n  - {type: prompt, name: a, templat: x}\n",
        "unknown-key", "effects[0].templat", "templat", "template",
    ),
    "near miss of a key in a condition": (
        "effects:\n" + cel("true").replace("expr:", "exp:"),
        "unknown-key", "effects[0].if.exp", "exp", "expr",
    ),
    "near miss of the key of the type": (
        "effects:\n  - {typ: yield, name: a, template: x}\n",
        "unknown-key", "effects[0].typ", "typ", "type",
    ),
    "near miss of a tool": (
        "effects:\n  - {type: tool, name: a, provider: rigrep, params: {args: [x]}}\n",
        "unknown-tool", "effects[0].provider", "rigrep", "ripgrep",
    ),
    "a tool there isn't, in an inline": (
        "effects:\n  - {type: use, name: u, inline: 'effects: [{type: tool, name: a, provider: nosuch}]'}\n",
        "unknown-tool", "effects[0].inline", "inline", None,
    ),
    "near miss of an adapter": (
        "adapter: olama\neffects:\n" + STEP, "invalid-value", "adapter", "olama", "ollama",
    ),
    "near miss of an adapter, with a model": (
        "effects:\n  - {type: prompt, name: a, template: x, provider: 'opneai:gpt'}\n",
        "invalid-value", "effects[0].provider", "'opneai:gpt'", "openai",
    ),
    "near miss of an adapter in a fallback": (
        "effects:\n  - {type: prompt, name: a, template: x, provider_fallbacks: [antropic]}\n",
        "invalid-value", "effects[0].provider_fallbacks[0]", "antropic", "anthropic",
    ),
    "complexity without a band for the rest": (
        ("runtime:\n  complexity:\n    scoring: {enabled: true}\n"
        "    routing: {enabled: true, bands: [{name: a, max: 21, model: b}]}\neffects:\n" + STEP),
        "invalid-config", "runtime.complexity.routing.bands", "[{name: a, max: 21, model: b}]", None,
    ),
    "complexity with a signal there isn't": (
        "runtime: {complexity: {scoring: {weights: {lenght: 1}}}}\neffects:\n" + STEP,
        "invalid-config", "runtime.complexity.scoring.weights", "{lenght: 1}", None,
    ),
    "routing without the scores": (
        "runtime: {complexity: {routing: {enabled: true, bands: [{model: b}]}}}\neffects:\n" + STEP,
        "invalid-config", "runtime.complexity.routing.enabled", "true", None,
    ),
    "Windows line endings and text beyond ASCII": (
        "name: Größe 😀\r\neffects:\r\n  - {type: yield, name: a, template: ü, labl: é}\r\n",
        "unknown-key", "effects[0].labl", "labl", "label",
    ),
    "a parameter that its tool doesn't have": (
        tool("notion", "mode: get_page, page_id: x, title: x"),
        "unknown-key", "effects[0].params.title", "title", None,
    ),
    "near miss of a parameter": (
        tool("fs", "path: a.txt, encodng: utf-8"),
        "unknown-key", "effects[0].params.encodng", "encodng", "encoding",
    ),
    "near miss of a parameter that is needed": (
        tool("fs", "pth: a.txt"), "unknown-key", "effects[0].params.pth", "pth", "path",
    ),
    "a parameter that is needed and missing": (
        tool("fs", "mode: write, path: a.txt"),
        "missing-key", "effects[0].params", "{mode: write, path: a.txt}", None,
    ),
    "a parameter that is needed, and no params": (
        "effects:\n  - {type: tool, name: a, provider: fs}\n",
        "missing-key", "effects[0]", "{type: tool, name: a, provider: fs}", None,
    ),
    "none of two parameters": (
        tool("s3", "mode: put, bucket: b, key: k"),
        "missing-key", "effects[0].params", "{mode: put, bucket: b, key: k}", None,
    ),
    "near miss of a tool's mode": (
        tool("fs", "mode: raead, path: a.txt"), "invalid-value", "effects[0].params.mode", "raead", "read",
    ),
    "a mode that its tool doesn't have": (
        tool("fs", "mode: open, path: a.txt"), "invalid-value", "effects[0].params.mode", "open", None,
    ),
    "a parameter of another mode": (
        tool("fs", "path: a.txt, content: x"), "no-effect", "effects[0].params.content", "content", None,
    ),
    "a parameter without the one that it goes with": (
        tool("http", "url: x, overwrite: true"),
        "no-effect", "effects[0].params.overwrite", "overwrite", None,
    ),
    "two parameters that exclude each other": (
        tool("http", "url: x, json: 1, body: x"),
        "conflicting-keys", "effects[0].params.body", "body", None,
    ),
    "a parameter of the wrong kind": (
        tool("fs", "path: [a.txt]"), "wrong-type", "effects[0].params.path", "[a.txt]", None,
    ),
    "a parameter of the wrong kind that is left out": (
        tool("dns", "domain: x, nameservers: 9.9.9.9"),
        "wrong-type", "effects[0].params.nameservers", "9.9.9.9", None,
    ),
    "an entry of the wrong kind": (
        tool("agent", "prompt: x, extra_args: [-n, 5]"),
        "wrong-type", "effects[0].params.extra_args[1]", "5", None,
    ),
    "a tag nobody knows": ("effects: !nobody []\n", "other", "", "", None),
    "two documents": ("a: 1\n---\nb: 2\n", "yaml-syntax", "", "", None),
    "a character no text has": ("name: a\nlabel: \x07\n", "yaml-syntax", "", "", None),
    "a list": ("- a\n", "wrong-type", "", None, None),
    "near miss in a JSON text": (
        '{"effects":\t[{"type":\t"yield", "name": "a", "label": "\\ud83d\\ude00", "templte": "x"}]}',
        "unknown-key", "effects[0].templte", '"templte"', "template",
    ),
    "duplicate key in a JSON text": (
        '{"effects": [{"type": "yield", "name": "a", "name": "b"}]}',
        "duplicate-key", "effects[0].name", '"name"', None,
    ),
    "no JSON": ('{"effects": [}', "json-syntax", "", "", None),
    "a byte-order mark before a JSON text": ('\ufeff{"effects": []}', "json-syntax", "", "", None),
}  # fmt: skip


def using(path: str, more: str = "") -> str:
    return f"effects:\n  - {{type: use, name: u, path: {path}{more}}}\n"


def inlined(document: str, more: str = "", name: str = "u") -> str:
    return f"effects:\n  - {{type: use, name: {name}, inline: {json.dumps(document)}{more}}}\n"


def steps(params: list[tuple[str, str]]) -> str:
    """One step for each tool with its params, and what else it has."""
    return "effects:\n" + "".join(
        f"  - {{type: tool, name: s{index}, provider: {provider}, params: {{{given}}}}}\n"
        for index, (provider, given) in enumerate(params)
    )


#: Each has an error.
REFUSED = [
    ("shell", "command: cat, stdin: [a]"),
    ("shell", "command: cat, stdin: []"),
    ("sed", "args: [p], stdin: {a: 1}"),
    ("sed", "args: [p], stdin: 5"),
    ("shell", "command: pwd, cwd: 2026"),
    ("shell", "command: pwd, cwd: 2026-01-02"),
    ("shell", "command: pwd, cwd: false"),
    ("service", "action: start, name: a, command: [ls], cwd: [a]"),
    ("csv", "mode: write, input: [[1]], header: 'a,b'"),
    ("tar", "mode: extract, archive: a, destination: [x]"),
    ("zip", "mode: extract, archive: a, destination: 0"),
    ("ffmpeg", "input: a, output: b, flags: {a: 1}"),
    ("ffmpeg", "input: a, output: b, extra_inputs: 3"),
    ("http", "url: x, body: 5"),
    ("http", "url: x, body: 0"),
    ("http", "url: x, body: {}"),
    ("s3", "mode: put, bucket: a, key: b, content: false"),
    ("email_smtp", "host: a, from_addr: b, to: c, body: d, subject: []"),
    ("clock", "format: {}"),
    ("web_search", "query: x, query_param: []"),
    ("s3", "mode: put, bucket: a, key: b, content: 5"),
    ("email_smtp", "host: a, from_addr: b, to: c, body: d, subject: [a]"),
    ("fs", "mode: open, file: notes.txt"),
    ("FS", "mode: WRITE, path: a, contnt: x, 'enc-oding': y"),
    ("fs", "mode: 5, path: a"),
    ("fs", "path: null"),
    ("fs", "path: 2024-01-01, 3: x, true: y"),
    ("notion", "title: x, content: y, mode: create_page"),
    ("notion", "mode: query_database, databse_id: x"),
    ("uuid", "version: 5"),
    ("uuid", "version: '5', namespace: dns"),
    ("uuid", "version: 2"),
    ("gzip", "input: a, from_path: 'true'"),
    ("gcalendar", "mode: create_event, summary: s, start: 1, end: [x]"),
    ("agent", "prompt: x, engine: pi, permission_mode: plan, trust_project_settings: 1"),
    ("agent", "prompt: {a: b}, engine: cloude_code, env: x, tools: [a, null]"),
    ("web_search", "query: x, engine: searxng, include_domains: [a.b], query_param: z"),
    ("web_search", "query: x, recency: days"),
    ("http", "url: x, json: 1, body: x, headers: x, redirects: Never"),
    ("weather", "json: true, format: x"),
    ("weather", "json: false, format: x"),
    ("regex", "pattern: a, input: b, flags: [ignorecase, NO]"),
    ("regex", "pattern: a, input: b, mode: sub, count: many"),
    ("service", "actoin: stop, name: a"),
    ("service", "action: start, name: [a], command: [], ports: [80, x]"),
    ("s3", "mode: put, bucket: b, key: k"),
    ("s3", "mode: put, bucket: b, key: k, content: x, path: y"),
    ("surrealdb", "mode: select"),
    ("mcp", "server: s, operation: cal"),
    ("mcp", "server: s"),
    ("systemone", "model: m, questions: {a: {type: noul, instructions: x}}, state: x, timeout: 1"),
    ("rss", f"url: x, limit: {'9' * 70}x, max_output_mbs: 1"),
    ("http", "url: x, parse: yaml"),
    ("github", "repo: a/b, mode: list_issues, state: merged"),
    ("comfyui", "prompt: x, image_output: file"),
    ("system_info", "sections: [cpu, cpus]"),
    ("playwright", "url: x, mode: steps"),
    ("email_smtp", "host: a, from_addr: b, to: c, body: d, username: e"),
    ("vector_search", "mode: add, collection: a, documents: [b], ids: c, embeddings: d, metadatas: e"),
    ("vector_search", "mode: delete, collection: a, ids_to_delete: [b], where: c"),
    ("vector_search", "collection: a, query_text: b, where: [c]"),
    ("http", "url: x, method: DELETE, params: id=5"),
    ("gpg", "mode: sign, input: a, signer: 0x12345678"),
    ("gpg", "mode: decrypt, input: a, output: [b]"),
    ("ffmpeg", "input: a, output: b, vf_drawtext: c"),
    ("github", "repo: a/b, mode: create_issue, title: c, labels: bug"),
    ("linear", "mode: list_issues, team: 7"),
    ("linear", "mode: list_issues, state: [a]"),
    ("gdrive", "mode: list, query: 5"),
    ("gdrive", "mode: upload, path: a, parent_id: 5"),
    ("slack", "channel: a, text: b, thread_ts: 1700000000.123400"),
    ("slack", "channel: a, text: b, blocks: x"),
    ("gpg", "recipient: a, inptu: b"),
    ("gpg", "mode: verify, signature: a"),
    ("gpg", "mode: sign, from_path: true"),
    ("hash", f"input: x, algorithm: {'é' * 70}"),
]

#: Each has only warnings.
LEFT_OUT = [
    ("fs", "path: a, content: x, recursive: true, zzz: 1, encodng: utf-8, max_output_mbs: 1"),
    ("http", "url: x, within: /a, overwrite: true"),
    ("ffmpeg", "input: a, output: b, flags: c, vf_drawtext: {text: x}, filter_complex: z, vf_drawtxt: x"),
    ("dns", "domain: x, nameservers: 9.9.9.9"),
    ("comfyui", "prompt: x, mdl: x"),
    ("email_smtp", "host: a, from_addr: b, to: c, body: d, password: e"),
    ("uuid", "namespace: dns, name: a"),
    ("gzip", "input: a, output: b"),
    ("vector_search", "collection: a, query_text: x, query_embedding: [1], ids: [a]"),
    ("7z", "args: [a], arg: b, '{{x}}': c"),
    ("surrealdb", "mode: select, target: '{{input.t}}', record: 'a:b', table: c"),
]

#: Nothing is wrong with these, or nobody knows it yet.
NOT_WRONG = [
    ("fs", "mode: '{{input.mode}}', content: x, path: a"),
    ("fs", "'{{input.key}}': a"),
    ("fs", "mode: {from: input.mode}, path: {from: input.path}, recursive: true"),
    ("rss", "url: '{{input.url}}', limit: '{{input.limit}}', max_output_mb: 3"),
    ("http", "url: x, headers: {a: {secret: k}}, save_to: a, within: {from: input.within}, max_bytes: 5"),
    ("http", "url: x, headers: [[a, b]], params: {}, body: '5'"),
    ("shell", "command: ls, args: [-n, 5, true], cwd: null, allow_nonzero: 'no'"),
    ("web_search", "query: x, recency: week, query_param: q"),
    ("regex", "pattern: a, input: b, mode: sub, replacement: c, flags: [IgnoreCase, '{{input.flag}}'], count: ' 1 '"),
    ("port_check", "host: a, port: ' 80 ', timeout_ms: 1.5e3"),
    ("clock", "epoch: 1, format: 5"),
    ("json", "mode: Extract, path: a"),
    ("json", "mode: '', input: x"),
    ("uuid", "version: '{{input.version}}', name: a"),
    ("wikipedia", "title: x, mode: ' '"),
    ("ffmpeg", "input: a, output: b, flags: -an, filter_complex: z"),
    ("comfyui", "prompt: x, seed: '7'"),
    ("gpg", "recipient: a, input: ''"),
    ("gpg", "mode: verify, signature: a, from_path: true"),
    ("email_smtp", "host: a, from_addr: b, to: c, body: d, username: '', password: ''"),
    ("email_smtp", "host: a, from_addr: b, to: c, body: d, username: '{{input.user}}'"),
    ("email_smtp", "host: a, from_addr: b, to: c, body: d, username: {from: input.user, default: null}"),
    ("agent", "prompt: x, thinking: low, engine: '{{input.engine}}', tools: []"),
    # Empty, `false` or 0: many tools take it as if it weren't there.
    ("agent", "prompt: x, engine: claude_code, thinking: ''"),
    ("agent", "prompt: x, engine: pi, permission_mode: ' '"),
    ("agent", "prompt: x, engine: '', thinking: low"),
    ("agent", "prompt: x, engine: ' pi ', thinking: low"),
    ("web_search", "query: x, engine: duckduckgo, include_domains: [], recency: ''"),
    ("web_search", "query: x, engine: '', recency: week"),
    ("weather", "json: true, format: ''"),
    ("surrealdb", "mode: select, target: '', record: 'a:b'"),
    ("fs", "path: a, encoding: false"),
    ("uuid", "version: 0"),
    ("service", "action: start, name: a, command: [ls], cwd: '2026'"),
    ("shell", "command: cat, stdin: {from: input.rows, as: json}, cwd: ''"),
    ("csv", "mode: write, input: [[1]], header: ''"),
    ("ffmpeg", "input: a, output: b, flags: [-crf, 23], extra_inputs: a, map: 0"),
    ("http", "url: x, body: []"),
    ("web_search", "query: x, engine: brave, query_param: []"),
    ("http", "url: x, body: ''"),
    ("email_smtp", "host: a, from_addr: b, to: c, body: d, subject: 0"),
    ("email_smtp", "host: a, from_addr: b, to: c, body: d, subject: 2026-01-02"),
    ("slack", "mode: false, channel: a, text: b"),
    ("github", "mode: 0, repo: a/b"),
    ("gdrive", "mode: []"),
    # Two that exclude each other, or of which one overrides the other: what is
    # filled in can turn out to be nothing.
    ("http", "url: x, method: POST, json: {from: input.data, default: null}, body: {from: input.text, default: null}"),
    ("http", "url: x, method: POST, json: {a: 1}, body: {from: input.text, default: null}"),
    ("webhook", "url: x, json: {from: input.data, default: null}, data: {from: input.text, default: null}"),
    ("s3", "mode: put, bucket: b, key: k, content: {from: input.text, default: null}, path: y"),
    ("weather", "json: true, format: '{{input.format}}'"),
    ("weather", "json: {from: input.json}, format: x"),
    ("surrealdb", "mode: select, target: '{{input.t}}', record: 'a:b'"),
    ("surrealdb", "mode: select, target: 'a', record: '{{input.r}}'"),
    ("ffmpeg", "input: a, output: b, filter_complex: '{{input.filter}}', flags: [-an]"),
]

ABSORBED = """effects:
  - {type: tool, name: a, provider: fs, on_error: skip}
  - {type: tool, name: b, provider: fs, on_error: continue, params: {pth: x}}
  - {type: loop, name: l, each: {in: input.rows}, on_error: break, body: [{type: tool, name: c, provider: fs}]}
  - type: dynamic
    name: d
    on_error: continue
    effects:
      - {type: if, if: {mode: cel, expr: "true"}, then: [{type: tool, name: e, provider: fs}]}
      - {type: use, name: u, inline: "effects: [{type: tool, name: f, provider: fs}]"}
  - {type: use, name: v, on_error: skip, inline: "effects: [{type: tool, name: g, provider: fs}]"}
  - {type: tool, name: h, provider: fs, params_json: '{}'}
  - {type: tool, name: i, provider: fs, params: {pth: x, mode: open, path: 1}, params_json: '{}'}
  - {type: tool, name: j, provider: comfyui, prompt: x}
  - {type: tool, name: k, provider: "{{input.tool}}", params: {x: y}}
interface: {inputs: {rows: {type: array}, tool: {type: string}}}
"""

NO_TOOL = "effects:\n  - {type: tool, name: a, provider: rigrep, params: {args: [x]}}\n"
TYPO = "effects:\n  - {type: yield, name: a, templat: x}\n"
GROUPS = "runtime: {concurrency_groups: {gpu: 1}}\n"
WRONG_SOURCES = "runtime: {library: {sources: [{type: nope}]}}\n"

#: Of a parameter that the tool needs, where the run goes on without the step.
MISSPELLED = tool("fs", "mode: read, pth: a").replace("name: a", "name: a, on_error: skip")

#: Documents that use others, in one folder: their files, and the one to check.
#: A run starts in that folder.
#: With an unnamed `if`, a loop, a used document, and one that is only known later.
RULED = (
    "effects:\n"
    "  - {type: yield, name: approve, template: x}\n"
    "  - {type: dynamic, name: leaving, effects: [{type: yield, name: pay, template: x}]}\n"
    "  - type: loop\n    each: {in: input.x, as: x}\n    body:\n"
    "      - {type: if, if: {mode: model, template: x}, then: [{type: yield, name: patch, template: x}]}\n"
    "  - {type: use, name: inner, path: b.yml}\n"
    "  - {type: use, name: written, inline: 'effects: [{type: yield, name: log, template: x}]'}\n"
)
OPEN = "  - {type: use, name: later, inline: '{{{input.text}}}'}\n"
LOOKS = "effects:\n" + STEP + "finally:\n  - {type: yield, name: tidy, template: x}\n"


def ruled(*rules: str, more: str = "") -> dict[str, str]:
    listed = "".join(f"  - {{{rule}}}\n" for rule in rules)
    return {"a.yml": RULED + more + "rules:\n" + listed, "b.yml": LOOKS}


USED_DOCUMENTS: dict[str, tuple[dict[str, str], str]] = {
    "rules that name no step": (
        ruled(
            "step: pai, at_most: 3", "step: leaving.pax, at_most: 3", "step: inner.lok, at_most: 3",
            "step: tidi, always_after: loook", "step: written.log, only_after: patsch",
            "step: nobody, always: true", "step: inner.pay, at_most: 3",
            # These are there.
            "step: pay, at_most: 3", "step: leaving.pay, at_most: 3", "step: inner.look, at_most: 3",
            "step: patch, at_most: 9", "step: leaving, at_most: 1", "step: written.log, at_most: 1",
        ),
        "a.yml",
    ),
    "rules about steps that nobody knows yet": (
        ruled("step: later.pax, at_most: 3", "step: leaving.pax, at_most: 3", more=OPEN), "a.yml",
    ),
    "conditions of rules that can't be read": (
        ruled(
            "step: pay, only_after: approve, when: 'valu == 1'",
            "step: pay, only_after: approve, when: 'value =='",
            "step: pay, only_after: approve, when: \"state.prime.approve.value == 'x'\"",
            "step: pay, only_after: approve, when: 'input == 1'",
            "step: pay, only_after: approve, when: \"state.prime.leaving.approve.value.ok != state.input.x\"",
        ),
        "a.yml",
    ),
    "rules that say nothing, or too much": (
        ruled("step: pay", "at_most: 1, always: true, step: pay", "always: false, step: pay",
              "step: pay, at_most: 1, always_after: look, always: false", "only_aftr: look, step: pay"),
        "a.yml",
    ),
    "rules whose path begins with prime": (
        ruled("step: prime.leaving.pay, at_most: 1", "step: prime.look, at_most: 1",
              "step: prime.lok, at_most: 1"),
        "a.yml",
    ),
    "a used document with a rule that names no step": (
        {"a.yml": using("b.yml"), "b.yml": LOOKS + "rules:\n  - {step: lok, at_most: 1}\n"}, "a.yml",
    ),
    "an inline document with a rule that names no step": (
        {"a.yml": inlined(LOOKS + "rules:\n  - {step: lok, at_most: 1}\n")}, "a.yml",
    ),
    "one that isn't checked, one with a tag and one that lets go on": (
        {"a.yml": inlined(LOOKS + "rules:\n  - {step: lok, at_most: 1}\n", ", validate: false")
         + inlined(LOOKS + "rules:\n  - {step: lok, at_most: 1}\n# {{input.x}}\n", name="v").partition("\n")[2]
         + inlined(LOOKS + "rules:\n  - {step: lok, at_most: 1}\n", ", on_error: skip", "w").partition("\n")[2]},
        "a.yml",
    ),
    "an inline document in another one, with a rule about a used document": (
        {"flows/a.yml": inlined(inlined(using("b.yml") + "rules:\n  - {step: lok, at_most: 1}\n", name="in")),
         "flows/b.yml": LOOKS, "b.yml": "effects:\n  - {type: yield, name: lok, template: x}\n"},
        "flows/a.yml",
    ),
    "documents from a library with rules": (
        {"a.yml": "effects:\n" + "".join(
            f"  - {{type: use, name: u{n}, ref: {ref}}}\n"
            for n, ref in enumerate(["wrong", "wrong, validate: false", "none"])
         ) + "runtime: {library: {sources: [{type: folder, path: lib}]}}\n",
         "lib/wrong.yml": LOOKS + "rules:\n  - {step: lok, at_most: 1}\n",
         "lib/none.yml": LOOKS + "rules: [{step: lok}]\n"},
        "a.yml",
    ),
    "a used document that isn't there": ({"a.yml": using("gone.yml")}, "a.yml"),
    "a used document that isn't there, let go on": (
        {"a.yml": using("gone.yml", ", on_error: skip")}, "a.yml",
    ),
    "a used document that isn't there, in a group let go on": (
        {"a.yml": "effects:\n  - type: dynamic\n    name: g\n    on_error: continue\n    effects:\n"
        "      - {type: use, name: u, path: gone.yml}\n"}, "a.yml",
    ),
    "a used orchestration that isn't there": (
        {"a.yml": using("gone").replace("path:", "orchestration:")}, "a.yml",
    ),
    "a used document with a mistake": ({"a.yml": using("b.yml"), "b.yml": TYPO}, "a.yml"),
    "a used document with a mistake, not validated": (
        {"a.yml": using("b.yml", ", validate: false"), "b.yml": TYPO}, "a.yml",
    ),
    "a used document that doesn't compile": (
        {"a.yml": using("b.yml"), "b.yml": "effects:\n  - {type: yield, name: a, template: '{{#x}}'}\n"},
        "a.yml",
    ),
    "a used document that is no mapping": ({"a.yml": using("b.yml"), "b.yml": "- x\n"}, "a.yml"),
    "a used document with a prompt's file that isn't there": (
        {"a.yml": using("b.yml"), "b.yml": "effects:\n  - {type: prompt, name: a, template: {file: p.txt}}\n"},
        "a.yml",
    ),
    "a used document with a tool that isn't there": ({"a.yml": using("b.yml"), "b.yml": NO_TOOL}, "a.yml"),
    "a used document with a parameter that its tool refuses": (
        {"a.yml": using("b.yml"), "b.yml": tool("fs", "path: 1") + "  - {type: tool, name: b, provider: fs}\n"},
        "a.yml",
    ),
    "misspelled parameters of used documents, each found by two ways": (
        {"a.yml": "effects:\n  - type: dynamic\n    name: g\n    effects:\n"
         "      - {type: use, name: u, path: b.yml}\n"
         "  - {type: use, name: v, path: sub/c.yml}\n"
         "  - type: use\n    name: w\n    inline: |\n      effects:\n"
         "        - {type: use, name: x, path: d.yml}\n",
         "b.yml": MISSPELLED + "  - {type: use, name: u, path: sub/c.yml}\n",
         "sub/c.yml": tool("json", "input: '[1]', indent: 2, zz: 1"),
         "d.yml": tool("hash", "input: a, algoritm: md5")},
        "a.yml",
    ),
    "library sources that are wrong, and nothing from a library": (
        {"a.yml": WRONG_SOURCES + tool("hash", "input: a")},
        "a.yml",
    ),
    "parameters that tools refuse, or leave out": ({"a.yml": steps(REFUSED)}, "a.yml"),
    "parameters that tools leave out": ({"a.yml": steps(LEFT_OUT)}, "a.yml"),
    "parameters that are right, or not known yet": ({"a.yml": steps(NOT_WRONG)}, "a.yml"),
    # (`/srv` is no whole path on Windows: electricity's test leaves this one out there.)
    "a download that has to stay in a folder": (
        {"a.yml": steps([("http", "url: x, save_to: a, within: /srv/a, overwrit: true")])}, "a.yml",
    ),
    "wrong parameters where the run goes on": ({"a.yml": ABSORBED}, "a.yml"),
    "a used document with a group that isn't there": (
        {"a.yml": GROUPS + using("b.yml"),
        "b.yml": "effects:\n  - {type: tool, name: a, provider: json, params: {input: x}, group: cpu}\n"},
        "a.yml",
    ),
    "a mistake two documents down, found by two ways": (
        {"a.yml": using("b.yml", ", on_error: skip") + using("sub/c.yml").split("\n", 1)[1].replace("name: u", "name: v"),
        "b.yml": using("sub/c.yml"), "sub/c.yml": using("d.yml"), "sub/d.yml": TYPO},
        "a.yml",
    ),
    "a misspelled input in what a document is given and what is asked about it": (
        {"a.yml": INPUT + using("b.yml", ", inputs: {x: '{{input.topc}}'}, "
        "expect: {mode: model, template: '{{input.topc}}?'}"),
        "b.yml": "effects:\n" + STEP},
        "a.yml",
    ),
    "a path from the folder that the run starts in": (
        {"flows/a.yml": using("flows/b.yml"), "flows/b.yml": using("flows/gone.yml")}, "flows/a.yml",
    ),
    "two files of a name, in a document that is used by two others": (
        {"flows/a.yml": using("b.yml") + using("../c.yml").split("\n", 1)[1].replace("name: u", "name: v"),
        "flows/b.yml": using("sub/d.yml"), "flows/sub/d.yml": "effects:\n" + STEP,
        "b.yml": NO_TOOL, "sub/d.yml": NO_TOOL, "c.yml": using("flows/b.yml")},
        "flows/a.yml",
    ),
    "two files of a name, and a mistake in the one that is taken": (
        {"flows/a.yml": using("b.yml", ", on_error: skip"), "flows/b.yml": TYPO, "b.yml": "effects:\n" + STEP},
        "flows/a.yml",
    ),
    "two files of a name, for the older field": (
        {"flows/a.yml": using("b.yml").replace("path:", "orchestration:"),
        "flows/b.yml": "effects:\n" + STEP, "b.yml": NO_TOOL},
        "flows/a.yml",
    ),
    "two files of a name, with a slash at its end": (
        {"flows/a.yml": using("./b.yml/"), "flows/b.yml": "effects:\n" + STEP, "b.yml": NO_TOOL},
        "flows/a.yml",
    ),
    "documents that use each other from the folder that the run starts in": (
        {"flows/a.yml": using("flows/b.yml"), "flows/b.yml": using("flows/a.yml")}, "flows/a.yml",
    ),
}
