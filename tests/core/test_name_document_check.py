"""Document-level checks for the top-level `name:` and `description:` keys
(#908), and the refusal of a top-level `label:`, which `name:` replaced.

A non-string `name:` or `description:` is an ordinary schema violation,
shared by every caller of `structural_errors` (`cof check`, `cof run`, a
`use` child loading) like any other wrong-typed key. A malformed Mustache
template in `name:` is different: `name_syntax_error` is checked only by
`cof check` (`cli.runtime_shim.validate`) — deliberately not folded into
`structural_errors`, so `cof run` and a `use` child reaching one anyway
warn and continue instead of aborting (see `core.label`,
`test_run_label.py`).
"""

from __future__ import annotations

from pathlib import Path

import pytest

from circuitry.cli.runtime_shim import validate
from circuitry.core.document_check import (
    name_syntax_error,
    schema_errors,
    structural_errors,
    unknown_key_warnings,
)

_EFFECTS = [{"type": "tool", "name": "t", "provider": "json", "params": {"input": "1"}}]
_TOOL_STEP = "effects:\n  - type: tool\n    name: t\n    provider: json\n    params:\n      input: '1'\n"
_LABEL_REFUSAL = "top level: key 'label' is now 'name' — use name: instead."


@pytest.mark.parametrize("key", ["name", "description"])
def test_non_string_name_or_description_is_a_schema_error(key: str) -> None:
    errors = schema_errors({key: 123, "effects": _EFFECTS})
    assert errors == [f"{key}: 123 is not of type 'string'"]
    assert structural_errors({key: 123, "effects": _EFFECTS}) == errors


def test_string_name_and_description_are_known_keys() -> None:
    doc = {
        "name": "ticket {{input.ticket}}",
        "description": "Says what it does.",
        "effects": _EFFECTS,
    }
    assert structural_errors(doc) == []
    assert unknown_key_warnings(doc) == []


def test_a_top_level_label_is_refused_saying_to_use_name() -> None:
    doc = {"label": "ticket {{input.ticket}}", "effects": _EFFECTS}
    assert structural_errors(doc) == [_LABEL_REFUSAL]
    assert unknown_key_warnings(doc) == []


def test_a_non_string_top_level_label_is_refused_the_same_way() -> None:
    assert structural_errors({"label": 123, "effects": _EFFECTS}) == [_LABEL_REFUSAL]


@pytest.mark.parametrize("key", ["Label", "LABEL", " label "])
def test_a_top_level_label_in_any_case_is_refused_the_same_way(key: str) -> None:
    doc = {key: "ticket {{input.ticket}}", "effects": _EFFECTS}
    assert structural_errors(doc) == [_LABEL_REFUSAL]
    assert unknown_key_warnings(doc) == []


def test_name_syntax_error_on_malformed_template() -> None:
    reason = name_syntax_error({"name": "{{#open", "effects": _EFFECTS})
    assert reason is not None
    assert reason.startswith("name: malformed Mustache template:")


def test_name_syntax_error_none_for_well_formed_template() -> None:
    assert name_syntax_error({"name": "ticket {{input.ticket}}", "effects": _EFFECTS}) is None


def test_name_syntax_error_none_for_non_string_or_missing() -> None:
    assert name_syntax_error({"name": 123, "effects": _EFFECTS}) is None
    assert name_syntax_error({"effects": _EFFECTS}) is None


def test_name_syntax_error_not_folded_into_structural_errors() -> None:
    """A malformed `name:` is NOT a `structural_errors` violation — only
    `cof check`'s own `name_syntax_error` call catches it (see
    `test_run_label.py` for `cof run` continuing past one)."""
    assert structural_errors({"name": "{{#open", "effects": _EFFECTS}) == []


def test_cof_check_rejects_a_malformed_name(tmp_path: Path) -> None:
    doc = tmp_path / "doc.yml"
    doc.write_text("name: '{{#open'\n" + _TOOL_STEP, encoding="utf-8")
    result = validate(doc)
    assert result["ok"] is False
    assert result["errors"] == ["name: malformed Mustache template: unclosed tag at line 1"]


def test_cof_check_rejects_a_non_string_name(tmp_path: Path) -> None:
    doc = tmp_path / "doc.yml"
    doc.write_text("name: 123\n" + _TOOL_STEP, encoding="utf-8")
    result = validate(doc)
    assert result["ok"] is False
    assert result["errors"] == ["name: 123 is not of type 'string'"]


def test_cof_check_rejects_a_top_level_label(tmp_path: Path) -> None:
    doc = tmp_path / "doc.yml"
    doc.write_text("label: 'ticket {{input.ticket}}'\n" + _TOOL_STEP, encoding="utf-8")
    result = validate(doc)
    assert result["ok"] is False
    assert result["errors"] == [_LABEL_REFUSAL]


def test_cof_check_accepts_a_well_formed_name_and_a_description(tmp_path: Path) -> None:
    doc = tmp_path / "doc.yml"
    doc.write_text(
        "name: 'ticket {{input.ticket}}'\ndescription: Says what it does.\n" + _TOOL_STEP,
        encoding="utf-8",
    )
    result = validate(doc)
    assert result["ok"] is True
