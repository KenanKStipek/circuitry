"""docs/guidebook/grammar.md and orchestration.schema.json name the same fields.

The schema decides what a document may hold; the grammar is the page people
read. This test reads the shapes out of the grammar and compares them with the
schema, both ways: every effect type, and every field of the document and of
every effect, at every depth. A field added to the schema alone fails here
under its own name.

Where the schema leaves an object open (``params``, a condition's
``criteria``), there is nothing to compare with, and the grammar may say more.
"""

from __future__ import annotations

import copy
import json
import re
from pathlib import Path
from typing import Any

from circuitry.core.document_check import _EXTRA_TOP_LEVEL_KEYS, _LEGACY_CONTAINER_KEYS

GRAMMAR = Path("docs/guidebook/grammar.md")
SCHEMA = Path("src/circuitry/schema/orchestration.schema.json")

#: ``runtime`` and ``plugins``: top-level keys that the run reads itself. The
#: schema doesn't list them, and the grammar says so.
OUTSIDE_THE_SCHEMA = _EXTRA_TOP_LEVEL_KEYS - _LEGACY_CONTAINER_KEYS

CODE_BLOCK = re.compile(r"^```\n(.*?)^```$", re.MULTILINE | re.DOTALL)
PRODUCTION = re.compile(r"^([A-Z][a-z]\w*) *::=", re.MULTILINE)
KEY = re.compile(r'"?([A-Za-z_]\w*)"?\??\s*:')
NAME = re.compile(r"[A-Za-z_]\w*")

Fields = dict[str, list[Any]]


# --- the grammar -----------------------------------------------------------


def _without_comments(block: str) -> str:
    """*block* without its ``— comments`` and the lines that continue one,
    which start at or after the column it started in."""
    lines: list[str] = []
    column: int | None = None
    for line in block.splitlines():
        start = len(line) - len(line.lstrip())
        if column is not None and line.strip() and start >= column and "—" not in line:
            continue
        code, dash, _ = line.partition("—")
        column = len(code) if dash else None
        lines.append(code)
    return "\n".join(lines)


def _productions(grammar: str) -> dict[str, str]:
    """``{name: right-hand side}`` of the document and effect shapes, without
    those of ``runtime.complexity``, which is config and not in the schema."""
    language = grammar.split("## Cybernetic overlay", 1)[0]
    found: dict[str, str] = {}
    for block in CODE_BLOCK.findall(language):
        _, *parts = PRODUCTION.split(_without_comments(block))
        found.update(zip(parts[::2], parts[1::2], strict=True))
    return found


def _quoted(text: str) -> list[str]:
    return re.findall(r"'([^']*)'", text)


def _group_end(text: str, start: int) -> int:
    """Where the ``{…}`` that opens at *start* ends."""
    depth = 0
    for index in range(start, len(text)):
        depth += {"{": 1, "}": -1}.get(text[index], 0)
        if depth == 0:
            return index
    raise AssertionError(f"a brace is never closed: {text[start : start + 80]!r}")


def _group_fields(text: str) -> list[tuple[str, str]]:
    """The ``key: value`` pairs of one ``{…}``, given its inside."""
    keys: list[tuple[str, int, int]] = []
    index = 0
    while index < len(text):
        if text[index] == "{":
            index = _group_end(text, index) + 1
        elif match := KEY.match(text, index):
            keys.append((match.group(1), index, match.end()))
            index = match.end()
        elif match := NAME.match(text, index):
            index = match.end()
        else:
            index += 1
    ends = [start for _, start, _ in keys[1:]] + [len(text)]
    return [
        (key, text[value:end]) for (key, _, value), end in zip(keys, ends, strict=True)
    ]


def _grammar_fields(shape: str, productions: dict[str, str]) -> Fields:
    """The fields that a value of *shape* may have, whichever alternative it takes."""
    shape = re.sub(r"'[^']*'", "''", shape)
    fields: Fields = {}
    index = 0
    while index < len(shape):
        if shape[index] == "{":
            end = _group_end(shape, index)
            for key, value in _group_fields(shape[index + 1 : end]):
                # `{ NAME: X … }` is a map: its entries' fields are X's.
                inner = (
                    _grammar_fields(value, productions)
                    if key == "NAME"
                    else {key: [value]}
                )
                for name, shapes in inner.items():
                    fields.setdefault(name, []).extend(shapes)
            index = end + 1
        elif match := NAME.match(shape, index):
            if match.group() in productions:
                named = _grammar_fields(productions[match.group()], productions)
                for name, shapes in named.items():
                    fields.setdefault(name, []).extend(shapes)
            index = match.end()
        else:
            index += 1
    return fields


def _grammar_effects(productions: dict[str, str]) -> dict[str, str]:
    """``{type: production}``, for each alternative of ``Effect``."""
    effects: dict[str, str] = {}
    for production in NAME.findall(productions["Effect"]):
        types = re.search(r"\btype:((?:\s*\|?\s*'\w+')+)", productions[production])
        assert types, f"grammar.md: {production} has no type"
        effects.update(dict.fromkeys(_quoted(types.group(1)), production))
    return effects


# --- the schema ------------------------------------------------------------


def _schema_fields(node: Any, schema: dict[str, Any]) -> Fields:
    """The fields that *node* describes, whichever alternative, for one value
    or for each entry of a list or a map. Empty for an effect, which is
    compared on its own."""
    if not isinstance(node, dict):
        return {}
    fields: Fields = {}
    if ref := node.get("$ref"):
        name = ref.removeprefix("#/$defs/")
        if name != "EffectDef":
            fields = _schema_fields(schema["$defs"][name], schema)
    for name, value in node.get("properties", {}).items():
        fields.setdefault(name, []).append(value)
    for inner in [
        *node.get("oneOf", []),
        *node.get("anyOf", []),
        node.get("items"),
        node.get("additionalProperties"),
    ]:
        for name, values in _schema_fields(inner, schema).items():
            fields.setdefault(name, []).extend(values)
    return fields


def _schema_effects(schema: dict[str, Any]) -> dict[str, str]:
    """``{type: definition}``, from the ``if``/``then`` chain of ``EffectDef``."""
    effects: dict[str, str] = {}
    node = schema["$defs"]["EffectDef"]
    while "then" in node:
        value = node["if"]["properties"]["type"]
        definition = node["then"]["$ref"].removeprefix("#/$defs/")
        effects.update(dict.fromkeys(value.get("enum") or [value["const"]], definition))
        node = node["else"]
    return effects


# --- the comparison --------------------------------------------------------


def _differences(
    path: str,
    shapes: list[str],
    nodes: list[Any],
    productions: dict[str, str],
    schema: dict[str, Any],
) -> list[str]:
    in_schema: Fields = {}
    for node in nodes:
        for name, values in _schema_fields(node, schema).items():
            in_schema.setdefault(name, []).extend(values)
    if not in_schema:
        return []
    in_grammar: Fields = {}
    for shape in shapes:
        for name, values in _grammar_fields(shape, productions).items():
            in_grammar.setdefault(name, []).extend(values)

    allowed = OUTSIDE_THE_SCHEMA if path == "document" else frozenset()
    found = [
        f"{path}.{name}: not in grammar.md"
        for name in in_schema.keys() - in_grammar.keys()
    ]
    found += [
        f"{path}.{name}: not in the schema"
        for name in in_grammar.keys() - in_schema.keys() - allowed
    ]
    for name in in_schema.keys() & in_grammar.keys():
        found += _differences(
            f"{path}.{name}", in_grammar[name], in_schema[name], productions, schema
        )
    return sorted(found)


def _grammar_against_schema(grammar: str, schema: dict[str, Any]) -> list[str]:
    productions = _productions(grammar)
    found = _differences(
        "document", [productions["Orchestration"]], [schema], productions, schema
    )
    in_grammar, in_schema = _grammar_effects(productions), _schema_effects(schema)
    found += [
        f"type {name}: not in grammar.md"
        for name in sorted(in_schema.keys() - in_grammar.keys())
    ]
    found += [
        f"type {name}: not in the schema"
        for name in sorted(in_grammar.keys() - in_schema.keys())
    ]
    for name in sorted(in_schema.keys() & in_grammar.keys()):
        shape, node = productions[in_grammar[name]], schema["$defs"][in_schema[name]]
        found += _differences(name, [shape], [node], productions, schema)
    return found


def _read() -> tuple[str, dict[str, Any]]:
    return GRAMMAR.read_text(encoding="utf-8"), json.loads(
        SCHEMA.read_text(encoding="utf-8")
    )


def test_grammar_and_schema_name_the_same_effects_and_fields() -> None:
    found = _grammar_against_schema(*_read())
    assert not found, "grammar.md and orchestration.schema.json differ:\n" + "\n".join(
        found
    )


def test_a_field_added_to_the_schema_is_missed_by_name() -> None:
    grammar, schema = _read()
    places = {
        "document.new_key": schema,
        "document.interface.inputs.new_key": schema["properties"]["interface"][
            "properties"
        ]["inputs"]["additionalProperties"],
        "loop.each.new_key": schema["$defs"]["LoopEffect"]["properties"]["each"],
        "prompt.split.merge.new_key": schema["$defs"]["PromptEffect"]["properties"][
            "split"
        ]["properties"]["merge"],
        "tool.retries.new_key": schema["$defs"]["RetryPolicyDef"],
        "report.new_key": schema["$defs"]["ReportEffect"],
    }
    for node in places.values():
        node["properties"]["new_key"] = {"type": "string"}
    found = _grammar_against_schema(grammar, schema)
    for place in places:
        assert f"{place}: not in grammar.md" in found


def test_a_field_or_type_only_the_grammar_has_is_named() -> None:
    grammar, schema = _read()
    less = copy.deepcopy(schema)
    del less["$defs"]["UseEffect"]["properties"]["allow_tools"]
    assert _grammar_against_schema(grammar, less) == [
        "use.allow_tools: not in the schema"
    ]

    more = grammar.replace("| Yield | Report\n", "| Yield | Report | Pause\n").replace(
        "Yield ::=", "Pause ::= { type: 'pause', name: NAME }\n\nYield ::="
    )
    assert _grammar_against_schema(more, schema) == ["type pause: not in the schema"]


def test_an_effect_type_the_grammar_lacks_is_named() -> None:
    grammar, schema = _read()
    seven = grammar.replace("| Reflector | Yield | Report\n", "| Reflector\n")
    assert _grammar_against_schema(seven, schema) == [
        "type report: not in grammar.md",
        "type yield: not in grammar.md",
    ]
