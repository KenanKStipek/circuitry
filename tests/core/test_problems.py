"""``cof check --json``'s ``problems``: the code, the place and the fix of
every sentence a check says (#1024)."""

from __future__ import annotations

import copy
import json
from pathlib import Path
from typing import Any

import pytest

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


STEP = "  - {type: yield, name: look, template: x}\n"
INPUT = "interface: {inputs: {topic: {type: string}}}\n"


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
        INPUT + "effects:\n  - {type: tool, name: a, provider: json, params: {text: {from: topic}}}\n",
        "unknown-state-path", "effects[0].params.text.from", "topic", "input.topic",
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
        "effects:\n  - {type: yeild, name: a, template: x}\n",
        "unknown-type", "effects[0].type", "yeild", None,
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
        "effects:\n  - {type: tool, name: a, provider: json, group: g, params: {}}\n",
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
}  # fmt: skip


@pytest.mark.parametrize("case", CASES)
def test_the_code_the_place_and_the_fix_of_a_problem(case: str, tmp_path: Path) -> None:
    text, code, path, place, fix = CASES[case]
    # The place of a step's own key is the key; the rest are values.
    problem = check(tmp_path, text)[0]
    shown = covered(text, problem["span"])
    assert (problem["code"], problem["document_path"], shown) == (code, path, place), problem
    assert (problem["fix"] and problem["fix"]["text"]) == fix


@pytest.mark.parametrize("case", [case for case in CASES if CASES[case][4]])
def test_a_fix_puts_its_problem_right(case: str, tmp_path: Path) -> None:
    text = CASES[case][0]
    problem = check(tmp_path, text)[0]
    after = check(tmp_path, fixed(text, problem["fix"]))
    assert [p for p in after if p["severity"] == "error"] == []
    assert problem["message"] not in [p["message"] for p in after]


def test_every_problem_of_every_document_has_a_code_of_its_own(tmp_path: Path) -> None:
    documents = [*CURATION.rglob("*.yml"), *BROKEN.rglob("*.yml")]
    assert len(documents) > 30
    for path in documents:
        for problem in validate(path, trust_document=True)["problems"]:
            assert problem["code"] in PROBLEM_CODES
            assert problem["code"] != "other", (path.name, problem)


def test_an_alias_is_no_place_to_edit(tmp_path: Path) -> None:
    text = "shared: &s {on_eror: skip}\neffects:\n  - {type: dynamic, name: a, <<: *s, effects: []}\n"
    [problem, *_] = check(tmp_path, text)
    assert problem["document_path"] == "effects[0].on_eror"
    assert covered(text, problem["span"]) == "<<: *s"
    assert problem["fix"] is None


def test_a_json_document_has_places_too(tmp_path: Path) -> None:
    text = (
        '﻿{"name":\t"\\ud83d\\ude00",\r\n "effects":\t[{"type": "yield", "name": "a", "templte": "x"}]}'
    )
    [problem] = check(tmp_path, text, "bom.json")
    assert problem["code"] == "json-syntax"
    text = text.removeprefix("﻿")
    problem = check(tmp_path, text, "doc.json")[0]
    assert covered(text, problem["span"]) == '"templte"'
    assert problem["span"]["start"]["line"] == 1
    assert check(tmp_path, fixed(text, problem["fix"]), "doc.json") == []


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
