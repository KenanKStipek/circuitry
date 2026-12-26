"""A reflector's plan that uses a document which can't be found is refused
before any of its steps runs (#1020), and what the refusal tells a document
from a library, which may not learn what its user has.

The rest is in the conformance cases ``c1020-reflector-plan-*``, which both
engines run; electricity looks up no `ref:`.
"""

from __future__ import annotations

from collections.abc import Sequence
from pathlib import Path
from typing import Any

import pytest
import yaml

from circuitry.adapters.base import GenerateOptions, GenerateResult
from circuitry.cli.config import CircuitryConfig
from circuitry.cli.runtime_shim import RunRequest, run

FIRST = {"type": "prompt", "name": "first", "template": "Do the first step."}


class Planner:
    """Answers the planning prompt with a plan, and every other one with text."""

    name = "stand-in"

    def __init__(self, *steps: dict[str, Any]) -> None:
        self.plan = yaml.safe_dump({"done": False, "effects": [FIRST, *steps]})
        self.asked: list[str] = []

    def generate(
        self,
        *,
        model: str,
        prompt: str,
        timeout_seconds: int = 120,
        options: GenerateOptions | None = None,
    ) -> GenerateResult:
        if "Propose steps." in prompt:
            return GenerateResult(text=self.plan, raw={})
        self.asked.append(prompt)
        return GenerateResult(text="done", raw={})


def _run(
    doc: Path,
    *steps: dict[str, Any],
    config: Any = None,
    allow: tuple[str, ...] = (),
    before: Sequence[dict[str, Any]] = (),
) -> Any:
    """Runs a reflector whose plan is a first step and *steps*, after the
    effects *before*. Returns the result, and whether that first step ran."""
    planning = {"type": "prompt", "name": "propose_steps", "template": "Propose steps."}
    reflector = {"type": "reflector", "name": "plan_it", "prime_template": "-", "effects": [planning]}
    doc.write_text(yaml.safe_dump({"effects": [*before, reflector]}), encoding="utf-8")
    planner = Planner(*steps)
    result = run(
        RunRequest(
            orchestration_path=doc,
            state_path=None,
            out_path=None,
            dry_run=False,
            validate_only=False,
            config=CircuitryConfig(runtime=config or {}),
            trust_document=True,
            allow_capabilities=frozenset(allow) or None,
            adapter=planner,
        )
    )
    return result, bool(planner.asked)


def _use(**named: str) -> dict[str, Any]:
    return {"type": "use", "name": "later", **named}


@pytest.fixture
def library_document(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """Where a document of a fetched library is."""
    monkeypatch.setenv("CIRCUITRY_CACHE_DIR", str(tmp_path / "home" / "cache"))
    tree = tmp_path / "home" / "cache" / "hub" / "abc123"
    tree.mkdir(parents=True)
    return tree / "doc.yml"


def test_a_ref_that_is_in_no_library_is_refused_before_the_first_step(tmp_path: Path) -> None:
    result, first_ran = _run(tmp_path / "doc.yml", _use(ref="test_parser"))
    assert not result.ok
    assert "Use effect 'later': ref 'test_parser' did not resolve in any" in result.error
    assert not first_ran
    record = result.state["prime"]["plan_it"]["meta"]["iterations"][0]
    assert "'test_parser' did not resolve" in record["error"]


def test_only_a_plan_that_runs_pins_what_it_uses(tmp_path: Path) -> None:
    """Looking a document up for the check is not using it."""
    shelf = tmp_path / "shelf"
    shelf.mkdir()
    for name in ("before", "there"):
        (shelf / f"{name}.yml").write_text(
            "effects: [{type: yield, name: y, template: found}]", encoding="utf-8"
        )
    config = {"library": {"sources": [{"type": "folder", "name": "mine", "path": str(shelf)}]}}
    before = {"type": "use", "name": "before", "ref": "mine:before"}
    there = {"type": "use", "name": "found", "ref": "mine:there"}

    def pins(result: Any) -> list[str]:
        return [pin["ref"] for pin in result.state["runtime"]["library_refs"]]

    result, first_ran = _run(tmp_path / "doc.yml", there, config=config, before=[before])
    assert result.ok, result.error
    assert first_ran
    assert pins(result) == ["mine:before", "mine:there"]

    missing = _use(path="no/such.yml")
    result, first_ran = _run(tmp_path / "doc.yml", there, missing, config=config, before=[before])
    assert not result.ok
    assert not first_ran
    assert pins(result) == ["mine:before"]


def test_a_library_that_was_never_fetched_is_named_and_not_fetched(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    monkeypatch.setenv("CIRCUITRY_CACHE_DIR", str(tmp_path / "cache"))

    def no_network(*args: Any, **kwargs: Any) -> Any:
        raise AssertionError("the check reached for the network")

    monkeypatch.setattr("urllib.request.urlopen", no_network)
    config = {"library": {"sources": [{"type": "github", "name": "hub", "repo": "owner/name"}]}}
    result, first_ran = _run(tmp_path / "doc.yml", _use(ref="hub:pipeline"), config=config)
    assert "`cof library refresh hub`" in result.error
    assert not first_ran


def test_a_name_with_a_template_left_in_it_is_not_judged(tmp_path: Path) -> None:
    """The plan's own tags are rendered before the check, so this one is put
    out of their reach; it reaches the step, which then has no such file."""
    result, first_ran = _run(tmp_path / "doc.yml", _use(path="{{=<% %>=}}{{which}}.yml"))
    assert "path '{{which}}.yml' not found" in result.error
    assert first_ran


@pytest.mark.parametrize("field", ["path", "orchestration"])
def test_a_library_document_does_not_learn_which_files_there_are(
    library_document: Path, tmp_path: Path, field: str
) -> None:
    here, nowhere = tmp_path / "here.yml", tmp_path / "nowhere.yml"
    here.write_text("effects: [{type: yield, name: y, template: MINE}]", encoding="utf-8")
    told = set()
    for file in (here, nowhere):
        result, first_ran = _run(library_document, _use(**{field: str(file)}))
        assert not first_ran
        told.add(result.error.replace(str(file), "<file>"))
    assert len(told) == 1, told
    assert "'<file>', not in the document's own folder, needs fs-read" in told.pop()
    # One that its user lets read their files gets what is there.
    result, _ = _run(library_document, _use(**{field: str(nowhere)}), allow=("fs-read",))
    assert "not found" in result.error


def test_a_library_document_does_not_learn_which_libraries_there_are(
    library_document: Path,
) -> None:
    private = {"type": "github", "name": "work", "repo": "acme/PRIVATE"}
    config = {"library": {"sources": [{"type": "curation"}, private]}}
    told = set()
    for ref in ("no/such", "work:such"):
        result, first_ran = _run(library_document, _use(ref=ref), config=config)
        assert not first_ran
        told.add(result.error.replace(ref, "<ref>"))
    assert len(told) == 1, told
    assert "ref '<ref>' did not resolve in any configured library source. Run" in told.pop()


def test_a_library_document_uses_what_came_with_it(library_document: Path) -> None:
    (library_document.parent / "part.yml").write_text(
        "effects: [{type: yield, name: y, template: found}]", encoding="utf-8"
    )
    result, first_ran = _run(library_document, _use(path="part.yml"))
    assert result.ok, result.error
    assert first_ran
