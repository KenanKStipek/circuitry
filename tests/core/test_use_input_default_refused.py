"""A `use` input written as `{from: <path>, default: ...}` is refused when
the document loads, rather than reaching the child as a literal mapping
with no warning (#891).
"""

from __future__ import annotations

from pathlib import Path
from typing import Any

import pytest
import yaml

from circuitry.cli.runtime_shim import validate
from circuitry.core.compiler import compile_orchestration
from circuitry.core.use import reference_path, reference_with_default_mistake

ECHO = {
    "effects": [
        {"type": "tool", "name": "noop", "provider": "json", "params": {"mode": "parse", "input": "true"}}
    ],
}


def _top_level_orch(got: Any) -> dict[str, Any]:
    return {
        "effects": [
            {
                "type": "use",
                "name": "sub",
                "inline": "effects:\n  - type: tool\n    name: noop\n    provider: json\n    params: {mode: parse, input: 'true'}\n",
                "inputs": {"got": got},
            }
        ]
    }


def _path_child_orch(tmp_path: Path, got: Any) -> dict[str, Any]:
    child = tmp_path / "echo.yml"
    child.write_text(yaml.dump(ECHO), encoding="utf-8")
    return {"effects": [{"type": "use", "name": "sub", "path": str(child), "inputs": {"got": got}}]}


# ── Recognition [REDACTED]


@pytest.mark.parametrize(
    "value",
    [
        {"from": "input.x", "default": []},
        {"from": "input.x", "as": "json", "default": []},
        {"from": "input.x", "default": None},
    ],
)
def test_reference_with_default_mistake_true(value: dict[str, Any]) -> None:
    assert reference_with_default_mistake(value) is True


@pytest.mark.parametrize(
    "value",
    [
        {"from": "input.x"},
        {"from": "input.x", "as": "json"},
        {"from": "2024-01-01", "to": "2024-12-31"},
        {"from": 5, "default": []},
        {"default": []},
        "plain string",
        5,
    ],
)
def test_reference_with_default_mistake_false(value: Any) -> None:
    assert reference_with_default_mistake(value) is False


def test_reference_path_still_recognizes_the_two_references() -> None:
    assert reference_path({"from": "input.x"}) == "input.x"
    assert reference_path({"from": "input.x", "as": "json"}) == "input.x"


# ── Compile-time refusal [REDACTED]


@pytest.mark.parametrize(
    "value",
    [
        {"from": "input.x", "default": []},
        {"from": "input.x", "as": "json", "default": []},
        {"from": "input.x", "default": None},
    ],
)
def test_compile_use_rejects_from_with_default(value: dict[str, Any]) -> None:
    orch = _top_level_orch(value)
    with pytest.raises(
        ValueError,
        match=r"Use effect 'sub' input 'got'.*a use input's reference is \{from: <path>\}.*takes no 'default'",
    ):
        compile_orchestration(orch=orch)


def test_compile_use_accepts_the_plain_reference() -> None:
    root = compile_orchestration(orch=_top_level_orch({"from": "input.x"}))
    assert root is not None


def test_compile_use_accepts_the_reference_with_as() -> None:
    root = compile_orchestration(orch=_top_level_orch({"from": "input.x", "as": "json"}))
    assert root is not None


def test_compile_use_keeps_a_literal_with_an_unrelated_key() -> None:
    root = compile_orchestration(
        orch=_top_level_orch({"from": "2024-01-01", "to": "2024-12-31"})
    )
    use_defn = root.effects[0]
    assert use_defn.inputs == {"got": {"from": "2024-01-01", "to": "2024-12-31"}}


def test_compile_use_keeps_a_literal_with_a_non_string_from_and_default() -> None:
    root = compile_orchestration(orch=_top_level_orch({"from": 5, "default": []}))
    use_defn = root.effects[0]
    assert use_defn.inputs == {"got": {"from": 5, "default": []}}


def test_check_rejects_from_with_default_inside_a_path_child(tmp_path: Path) -> None:
    """`cof check` on a document with a `path:` child reports the refusal
    once it reaches that child's own `use` effects -- the same moment it
    would report a refused report data leaf in that child."""
    child_path = tmp_path / "child.yml"
    child_path.write_text(
        yaml.dump(
            {
                "effects": [
                    {
                        "type": "use",
                        "name": "inner",
                        "inline": (
                            "effects:\n  - type: tool\n    name: noop\n    "
                            "provider: json\n    params: {mode: parse, input: 'true'}\n"
                        ),
                        "inputs": {"got": {"from": "input.x", "default": []}},
                    }
                ]
            }
        ),
        encoding="utf-8",
    )
    root_path = tmp_path / "root.yml"
    root_path.write_text(
        yaml.dump(
            {"effects": [{"type": "use", "name": "outer", "path": str(child_path)}]}
        ),
        encoding="utf-8",
    )

    result = validate(root_path)

    assert result["ok"] is False
    joined = " ".join(result["errors"])
    assert "Use effect 'inner' input 'got'" in joined
    assert "a use input's reference is {from: <path>}" in joined
