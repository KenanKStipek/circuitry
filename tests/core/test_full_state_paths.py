"""The path of a value is the names above it, from everywhere (#1095)."""

from __future__ import annotations

import copy
import json
from typing import Any

import pytest
import yaml
from state_path_documents import ITEMS, document, in_a_child, readers

from circuitry.core.compiler import compile_orchestration
from circuitry.core.dynamic import DynamicRuntime
from circuitry.core.store import Store


class _NoAdapter:
    name = "none"

    def generate(self, **_: Any) -> Any:
        raise AssertionError("no prompt in these documents")


def _prime(document: str, **inputs: Any) -> dict[str, Any]:
    store = Store({"input": inputs})
    definition = compile_orchestration(orch=yaml.safe_load(document))
    DynamicRuntime(definition, adapter=_NoAdapter(), model="m").execute(store=store)
    return store.state["prime"]


def test_a_group_in_an_unnamed_branch_after_another_step() -> None:
    prime = _prime(
        """
        effects:
          - type: if
            if: {mode: cel, expr: "true"}
            then:
              - {type: yield, name: x, template: "x"}
              - type: dynamic
                name: g
                effects:
                  - {type: yield, name: a, template: "A"}
                  - {type: yield, name: d, template: "[{{prime.g.a.value}}]"}
        """
    )
    assert prime["g"]["d"]["value"] == "[A]"


def test_a_group_in_a_loops_body_by_long_and_short_form() -> None:
    prime = _prime(
        """
        effects:
          - type: loop
            name: l
            each: {in: input.items, as: item}
            body:
              - type: dynamic
                name: g
                effects:
                  - {type: yield, name: a, template: "A{{item}}"}
                  - type: yield
                    name: b
                    template: "[{{prime.g.a.value}}] [{{a.value}}]"
        """,
        items=[1, 2],
    )
    loop = prime["l"]
    assert loop["iter_0"]["g"]["b"]["value"] == "[A1] [A1]"
    assert loop["iter_1"]["g"]["b"]["value"] == "[A2] [A2]"


def test_the_pass_before_of_a_loop_in_a_group() -> None:
    prime = _prime(
        """
        effects:
          - type: dynamic
            name: g
            effects:
              - type: loop
                name: l
                each: {in: input.items, as: item}
                body:
                  - {type: yield, name: s, template: "{{item}}"}
                  - type: yield
                    name: t
                    template: "{{prime.g.l.prev.s.value}}{{prime.l.prev.s.value}}"
        """,
        items=[1, 2],
    )
    loop = prime["g"]["l"]
    assert [loop[f"iter_{i}"]["t"]["value"] for i in (0, 1)] == ["", "11"]


def test_a_trees_branch_reads_its_own_steps_and_not_its_neighbors() -> None:
    prime = _prime(
        """
        effects:
          - type: dynamic
            name: t
            flow: tree
            max_concurrency: 1
            effects:
              - {type: yield, name: k, template: "K"}
              - type: dynamic
                name: g
                effects:
                  - {type: yield, name: a, template: "A"}
                  - type: yield
                    name: b
                    template: "[{{prime.t.g.a.value}}] [{{prime.t.k.value}}]"
              - type: if
                if: {mode: cel, expr: "true"}
                then:
                  - {type: yield, name: x, template: "X"}
                  - type: yield
                    name: y
                    template: "[{{prime.t.x.value}}] [{{prime.t.g.a.value}}]"
        """
    )
    assert prime["t"]["g"]["b"]["value"] == "[A] []"
    assert prime["t"]["y"]["value"] == "[X] []"


def test_the_name_in_the_loop_means_the_step_in_the_loop() -> None:
    prime = _prime(
        """
        effects:
          - type: dynamic
            name: g
            effects:
              - {type: yield, name: a, template: "before"}
          - type: loop
            name: l
            each: {in: input.items, as: item}
            body:
              - type: dynamic
                name: g
                effects:
                  - {type: yield, name: a, template: "inside"}
                  - {type: yield, name: b, template: "{{prime.g.a.value}}"}
              - {type: yield, name: c, template: "{{prime.g.a.value}}"}
        """,
        items=[1],
    )
    one_pass = prime["l"]["iter_0"]
    assert one_pass["g"]["b"]["value"] == one_pass["c"]["value"] == "inside"


def _assert_readers_got(prime: Any, expected: dict[str, dict[str, Any]]) -> None:
    got = readers(prime)
    for name, wanted in expected.items():
        value = json.loads(got[name]) if "json" in wanted else got[name]
        assert value == next(iter(wanted.values())), name


@pytest.mark.parametrize("seed", range(100))
def test_every_reader_of_a_random_document_gets_what_the_writer_wrote(seed: int) -> None:
    definition, expected = document(seed)
    store = Store(copy.deepcopy(ITEMS))
    compiled = compile_orchestration(orch=definition)
    DynamicRuntime(compiled, adapter=_NoAdapter(), model="m").execute(store=store)
    _assert_readers_got(store.state["prime"], expected)


@pytest.mark.parametrize("seed", range(100))
def test_it_reads_the_same_as_the_child_of_another_document(seed: int) -> None:
    """Its templates are rendered twice then (#1096)."""
    definition, expected = document(seed)
    store = Store(copy.deepcopy(ITEMS))
    compiled = compile_orchestration(orch=in_a_child(definition))
    DynamicRuntime(
        compiled,
        adapter=_NoAdapter(),
        model="m",
        runtime_config={"runtime": {"state": {"record_children": True}}},
    ).execute(store=store)
    _assert_readers_got(store.state["prime"], expected)
