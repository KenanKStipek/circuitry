"""Every property in the orchestration schema is documented in the reference.

`orchestration.schema.json` is the validation authority;
`docs/orchestration-reference.md` is the description of the language people
read. When the schema grows a field the reference never mentions, nobody can
discover it from the docs. This test fails in that case.

Documenting a field does not mean recommending it: a field that is runner or
config policy (`retries`, `provider_fallbacks`) is covered by a mention that
says so.
"""

from __future__ import annotations

import json
import re
from pathlib import Path

import pytest

PROJECT_ROOT = Path(__file__).resolve().parents[2]
REFERENCE_PATH = PROJECT_ROOT / "docs" / "orchestration-reference.md"
SCHEMA_PATH = PROJECT_ROOT / "src" / "circuitry" / "schema" / "orchestration.schema.json"

# JSON Schema keywords whose values are property-name -> subschema maps.
_PROPERTY_MAPS = ("properties", "patternProperties")

# Keywords whose values are name -> subschema maps of reusable definitions.
_DEFINITION_MAPS = ("$defs", "definitions")

# Keywords whose values are subschemas (or lists of subschemas) to descend into.
_SUBSCHEMA_KEYS = (
    "items",
    "additionalProperties",
    "if",
    "then",
    "else",
    "not",
    "allOf",
    "anyOf",
    "oneOf",
)


def _collect_property_names(node: object, acc: set[str]) -> None:
    """Recursively collect every property name declared anywhere in the schema."""
    if isinstance(node, list):
        for item in node:
            _collect_property_names(item, acc)
        return
    if not isinstance(node, dict):
        return

    for keyword in _PROPERTY_MAPS:
        props = node.get(keyword)
        if isinstance(props, dict):
            acc.update(props.keys())
            for sub in props.values():
                _collect_property_names(sub, acc)

    for keyword in _DEFINITION_MAPS:
        defs = node.get(keyword)
        if isinstance(defs, dict):
            for sub in defs.values():
                _collect_property_names(sub, acc)

    for keyword in _SUBSCHEMA_KEYS:
        if keyword in node:
            _collect_property_names(node[keyword], acc)


def _schema_property_names() -> set[str]:
    schema = json.loads(SCHEMA_PATH.read_text(encoding="utf-8"))
    names: set[str] = set()
    _collect_property_names(schema, names)
    return names


def test_schema_enumeration_is_non_trivial():
    """A broken collector must not silently pass everything."""
    names = _schema_property_names()
    assert len(names) > 40, f"Schema property collection looks broken: {sorted(names)}"
    # One field per nesting level.
    assert {"effects", "prompt_type", "max_attempts", "min_iterations"} <= names


@pytest.mark.parametrize("prop", sorted(_schema_property_names()))
def test_schema_property_is_documented_in_reference(prop: str):
    """Every schema property name appears (word-boundary) in the reference."""
    reference = REFERENCE_PATH.read_text(encoding="utf-8")

    assert re.search(rf"\b{re.escape(prop)}\b", reference), (
        f"Schema property '{prop}' is not mentioned anywhere in "
        f"docs/orchestration-reference.md. Document it where its effect or "
        f"section is described; if it is runner or config policy rather than "
        f"author-facing, say so there."
    )
