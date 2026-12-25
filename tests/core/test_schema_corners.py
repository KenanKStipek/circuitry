"""`uniqueItems`/`multipleOf`/`$ref`-chain corners (issue #778, step 5)."""

from __future__ import annotations

import math
import urllib.request
from pathlib import Path

import pytest

from circuitry.core.schema_corners import (
    MAX_REF_CHAIN_HOPS,
    MULTIPLE_OF_ERROR,
    _has_duplicate,
    extended_validator,
    ref_chain_depth_exceeds_cap,
    schema_well_formedness_error,
)


@pytest.mark.parametrize(
    ("items", "expected"),
    [
        ([1, 2, 1], True),
        ([1, 1.0], True),
        ([1, True], False),
        ([True, False], False),
        ([float("nan"), float("nan")], False),
        ([float("nan")], False),
        ([float("inf"), float("inf")], True),
        ([float("inf"), float("-inf")], False),
        ([float("-inf"), float("-inf")], True),
        ([{"a": 1, "b": 2}, {"b": 2, "a": 1}], True),
        ([{"a": 1, "b": 2}, {"a": 1, "b": 3}], False),
        ([[1], [True]], False),
        ([[1], [1]], True),
        # jsonschema's own `_utils.uniq` sorts then compares only adjacent
        # pairs; `[True]` (which its own `<` can't order against `[1]` at
        # all) sits between the two `[1]` elements once sorted, so the old
        # algorithm never compares them and misses the duplicate -- real
        # `jsonschema` confirmed to call this array unique.
        ([[1], [True], [1]], True),
        ([0, 1, True, 1.0], True),
        ([], False),
        ([1], False),
    ],
)
def test_has_duplicate_compares_every_pair(items: list, expected: bool) -> None:
    assert _has_duplicate(items) == expected


@pytest.mark.parametrize(
    "multiple_of",
    [0, -1, -0.5, "nope", True, False, float("nan"), float("inf"), float("-inf")],
)
def test_multiple_of_must_be_a_positive_number(multiple_of: object) -> None:
    assert schema_well_formedness_error({"multipleOf": multiple_of}) == MULTIPLE_OF_ERROR


@pytest.mark.parametrize("multiple_of", [1, 2, 0.5, 3.14])
def test_multiple_of_positive_number_is_well_formed(multiple_of: object) -> None:
    assert schema_well_formedness_error({"multipleOf": multiple_of}) is None


def test_multiple_of_is_found_nested() -> None:
    schema = {"properties": {"a": {"type": "integer", "multipleOf": 0}}}
    assert schema_well_formedness_error(schema) == MULTIPLE_OF_ERROR


def test_ref_chain_1000_hops_exceeds_the_cap() -> None:
    defs = {}
    for i in range(1000):
        defs[f"L{i}"] = {"$ref": f"#/$defs/L{i + 1}"} if i + 1 < 1000 else {"type": "object"}
    schema = {"$defs": defs, "$ref": "#/$defs/L0"}
    assert ref_chain_depth_exceeds_cap(schema)
    assert schema_well_formedness_error(schema) != MULTIPLE_OF_ERROR
    assert f"limit {MAX_REF_CHAIN_HOPS}" in (schema_well_formedness_error(schema) or "")


def test_ref_chain_of_exactly_the_cap_is_well_formed() -> None:
    defs = {}
    hops = MAX_REF_CHAIN_HOPS
    for i in range(hops):
        defs[f"L{i}"] = {"$ref": f"#/$defs/L{i + 1}"} if i + 1 < hops else {"type": "object"}
    schema = {"$defs": defs, "$ref": "#/$defs/L0"}
    assert not ref_chain_depth_exceeds_cap(schema)
    assert schema_well_formedness_error(schema) is None


def test_ref_chain_one_past_the_cap_exceeds_it() -> None:
    defs = {}
    hops = MAX_REF_CHAIN_HOPS + 1
    for i in range(hops):
        defs[f"L{i}"] = {"$ref": f"#/$defs/L{i + 1}"} if i + 1 < hops else {"type": "object"}
    schema = {"$defs": defs, "$ref": "#/$defs/L0"}
    assert ref_chain_depth_exceeds_cap(schema)
    assert schema_well_formedness_error(schema) is not None


def test_two_schema_ref_cycle_exceeds_the_cap() -> None:
    schema = {
        "$defs": {"A": {"$ref": "#/$defs/B"}, "B": {"$ref": "#/$defs/A"}},
        "$ref": "#/$defs/A",
    }
    assert ref_chain_depth_exceeds_cap(schema)
    assert schema_well_formedness_error(schema) is not None


def test_self_ref_exceeds_the_cap() -> None:
    schema = {"$ref": "#"}
    assert ref_chain_depth_exceeds_cap(schema)
    assert schema_well_formedness_error(schema) is not None


def test_a_cycle_through_an_in_place_applicator_exceeds_the_cap() -> None:
    schema = {"allOf": [{"$ref": "#"}]}
    assert ref_chain_depth_exceeds_cap(schema)
    assert schema_well_formedness_error(schema) is not None


def test_two_schema_cycle_through_any_of_exceeds_the_cap() -> None:
    schema = {
        "$defs": {
            "A": {"anyOf": [{"$ref": "#/$defs/B"}]},
            "B": {"anyOf": [{"$ref": "#/$defs/A"}]},
        },
        "$ref": "#/$defs/A",
    }
    assert ref_chain_depth_exceeds_cap(schema)
    assert schema_well_formedness_error(schema) is not None


def test_a_dangling_ref_counts_as_a_hop() -> None:
    schema = {"$ref": "#/$defs/missing"}
    assert not ref_chain_depth_exceeds_cap(schema)
    assert schema_well_formedness_error(schema) is None


def test_a_chain_of_dangling_refs_past_the_cap_exceeds_it() -> None:
    defs = {}
    hops = MAX_REF_CHAIN_HOPS + 1
    for i in range(hops):
        defs[f"L{i}"] = {"$ref": f"#/$defs/L{i + 1}"}
    schema = {"$defs": defs, "$ref": "#/$defs/L0"}
    assert ref_chain_depth_exceeds_cap(schema)
    assert schema_well_formedness_error(schema) is not None


def test_recursive_tree_schema_is_unaffected_by_the_ref_chain_cap() -> None:
    schema = {
        "type": "object",
        "properties": {
            "children": {"type": "array", "items": {"$ref": "#"}},
        },
    }
    assert not ref_chain_depth_exceeds_cap(schema)
    assert schema_well_formedness_error(schema) is None


def test_other_malformed_schema_still_reported() -> None:
    error = schema_well_formedness_error({"type": 5})
    assert error is not None
    assert error != MULTIPLE_OF_ERROR


def test_nan_is_not_finite_sanity() -> None:
    assert not math.isfinite(float("nan"))


OUTSIDE = "https://example.invalid/told?k=v"


@pytest.mark.parametrize(
    "schema",
    [
        {"$ref": OUTSIDE},
        {"$ref": f"{OUTSIDE}#/a"},
        {"$ref": "file:///etc/hosts"},
        {"properties": {"a": {"items": [{"$ref": OUTSIDE}]}}},
        {"properties": {"$ref": {"not": {"$ref": OUTSIDE}}}},
        {"$defs": {"a": {"$ref": OUTSIDE}}},
        {"$id": "https://example.invalid/root", "$ref": OUTSIDE},
        {"$ref": "other.json#/a"},
    ],
)
def test_a_ref_to_another_address_is_refused(schema: dict) -> None:
    found = schema_well_formedness_error(schema)
    assert found is not None
    assert found.startswith("$ref '")
    assert found.endswith("' is outside this schema, and schemas are never fetched")


@pytest.mark.parametrize(
    "schema",
    [
        {"$ref": "#/$defs/a", "$defs": {"a": {}}},
        {"$ref": "https://json-schema.org/draft/2020-12/schema"},
        {"$ref": "http://json-schema.org/draft-07/schema#"},
        {"$ref": "urn:a:b", "$defs": {"a": {"$id": "urn:a:b"}}},
        {"$ref": f"{OUTSIDE}#/$defs/b", "$id": OUTSIDE, "$defs": {"b": {}}},
        {"const": {"$ref": OUTSIDE}},
        {
            "$schema": "http://json-schema.org/draft-04/schema#",
            "id": "http://example.invalid/s",
            "properties": {"a": {"$ref": "http://example.invalid/s#/definitions/x"}},
            "definitions": {"x": {"type": "string"}},
        },
        {"properties": {"$ref": {"type": "string"}}},
    ],
)
def test_a_ref_that_stays_inside_is_fine(schema: dict) -> None:
    assert schema_well_formedness_error(schema) is None
    list(extended_validator(schema).iter_errors({"$ref": "x"}))


def test_a_validator_never_opens_an_address(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Also where the check above has nothing to say: `told` against the
    schema's own `$id` is an address like any other."""
    opened: list[str] = []
    monkeypatch.setattr(urllib.request, "urlopen", lambda request, *a, **k: opened.append(str(request)))
    file = tmp_path / "private.json"
    file.write_text('{"const": "MY-OWN-NOTES"}', encoding="utf-8")
    for schema in (
        {"$id": "https://example.invalid/a/", "$ref": "told"},
        {"$id": tmp_path.as_uri() + "/", "$ref": "private.json"},
        {"$ref": OUTSIDE},
        {"$ref": file.as_uri()},
    ):
        with pytest.raises(Exception, match="Unresolvable") as failure:
            list(extended_validator(schema).iter_errors("x"))
        assert "MY-OWN-NOTES" not in str(failure.value)
    assert opened == []
