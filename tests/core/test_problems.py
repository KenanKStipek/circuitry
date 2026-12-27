"""``cof check --json``'s ``problems``: the code, the place and the fix of
every sentence a check says (#1024)."""

from __future__ import annotations

import copy
import json
from pathlib import Path
from typing import Any

import pytest
from problem_cases import CASES, file_name

from circuitry.cli.config import CircuitryConfig
from circuitry.cli.runtime_shim import validate
from circuitry.core.document_check import structural_errors
from circuitry.core.finding import PROBLEM_CODES

ROOT = Path(__file__).resolve().parents[2]
CURATION = ROOT / "src/circuitry/curation"
BROKEN = ROOT / "electricity/crates/electricity-compiler/tests/inspect/documents"


def check(folder: Path, text: str, name: str = "doc.yml") -> list[dict[str, Any]]:
    path = folder / name
    path.write_bytes(text.encode("utf-8"))
    report = validate(path, trust_document=True)
    said = [(p["severity"], p["message"]) for p in report["problems"]]
    assert said == [
        *(("error", message) for message in report["errors"]),
        *(("warning", message) for message in report["warnings"]),
    ]
    return report["problems"]


def covered(text: str, span: dict[str, Any] | None) -> str | None:
    if span is None:
        return None
    return text.encode()[span["start"]["offset"] : span["end"]["offset"]].decode()


def fixed(text: str, fix: dict[str, Any]) -> str:
    data, span = text.encode(), fix["span"]
    before, after = data[: span["start"]["offset"]], data[span["end"]["offset"] :]
    return (before + fix["text"].encode() + after).decode()


@pytest.mark.parametrize("case", CASES)
def test_the_code_the_place_and_the_fix_of_a_problem(case: str, tmp_path: Path) -> None:
    text, code, path, place, fix = CASES[case]
    # The place of a step's own key is the key; the rest are values.
    problem = check(tmp_path, text, file_name(text))[0]
    shown = covered(text, problem["span"])
    assert (problem["code"], problem["document_path"], shown) == (code, path, place), problem
    assert (problem["fix"] and problem["fix"]["text"]) == fix


@pytest.mark.parametrize("case", [case for case in CASES if CASES[case][4]])
def test_a_fix_puts_its_problem_right(case: str, tmp_path: Path) -> None:
    text = CASES[case][0]
    problem, *others = check(tmp_path, text, file_name(text))
    after = check(tmp_path, fixed(text, problem["fix"]), file_name(text))
    messages = [p["message"] for p in after]
    assert problem["message"] not in messages
    # Nothing new is wrong, but for a warning that the error was hiding.
    assert {p["message"] for p in after if p["severity"] == "error"} <= {
        other["message"] for other in others
    }


@pytest.mark.parametrize("case", [case for case in CASES if case.startswith("near miss of")])
def test_one_mistake_is_one_problem(case: str, tmp_path: Path) -> None:
    text = CASES[case][0]
    assert len(check(tmp_path, text, file_name(text))) == 1


def test_each_slip_in_one_step_is_a_problem_of_its_own() -> None:
    step = {"type": "tool", "name": "a", "provider": "json", "expect": {"mode": "ce", "exp": "true"}}
    template = {"type": "prompt", "name": "b", "template": {"fil": "x.txt"}}
    assert structural_errors({"effects": [step, template]}) == [
        "effects[0].expect: Additional properties are not allowed ('exp' was unexpected) — did you mean 'expr'?",
        "effects[0].expect.mode: 'ce' is not one of ['cel', 'model'] — did you mean 'cel'?",
        "effects[1].template: Additional properties are not allowed ('fil' was unexpected) — did you mean 'file'?",
    ]


def test_a_key_that_is_missing_beside_a_misspelled_one_is_still_named() -> None:
    step = {"type": "use", "name": "a", "path": "x.yml", "lable": "x"}
    assert len(structural_errors({"effects": [step]})) == 1
    del step["path"]
    assert len(structural_errors({"effects": [step]})) == 2


def test_every_problem_of_every_document_has_a_code_of_its_own(tmp_path: Path) -> None:
    documents = [*CURATION.rglob("*.yml"), *BROKEN.rglob("*.yml")]
    assert len(documents) > 30
    for path in documents:
        for problem in validate(path, trust_document=True)["problems"]:
            assert problem["code"] in PROBLEM_CODES
            assert problem["code"] != "other", (path.name, problem)


def test_a_library_that_is_wrong_is_a_mistake_in_the_settings(tmp_path: Path) -> None:
    path = tmp_path / "doc.yml"
    path.write_text("effects:\n  - {type: use, name: a, ref: utilities/critique}\n", encoding="utf-8")
    config = CircuitryConfig(runtime={"library": {"sources": [{"type": "nope"}]}})
    (problem,) = validate(path, config=config, skip_preflight=True)["problems"]
    assert problem["code"] == "invalid-config"
    assert problem["message"].startswith("Unknown library source type")


def test_the_sentences_stay_plain_text(tmp_path: Path) -> None:
    path = tmp_path / "doc.yml"
    path.write_text("label: x\nflow: cot\neffects: []\n", encoding="utf-8")
    report = validate(path, trust_document=True)
    assert {type(sentence) for sentence in report["errors"] + report["warnings"]} == {str}


def test_the_reference_lists_every_code_and_shows_a_real_problem(tmp_path: Path) -> None:
    page = (ROOT / "docs/orchestration-reference.md").read_text(encoding="utf-8")
    section = page.split("### Problems as data\n")[1].split("\n---\n")[0]
    table = "".join(f"| `{code}` | {meaning} |\n" for code, meaning in PROBLEM_CODES.items())
    assert table in section
    shown = json.loads(section.split("```json\n")[1].split("```")[0])
    text = "effects:\n  - type: yield\n    name: look\n    templte: Hello\n"
    assert shown == check(tmp_path, text)[0]


def test_a_copy_of_a_sentence_is_plain_text() -> None:
    """A run copies what its steps return into its state."""
    found = structural_errors({"label": "x"})[0]
    assert type(copy.deepcopy(found)) is str
