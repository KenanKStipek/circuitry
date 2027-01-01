"""The mistakes in the file of ``cof eval``, each at its line (#1319)."""

from __future__ import annotations

import random
import re
from pathlib import Path
from typing import Any

import pytest
import yaml

from circuitry.cli.config import CircuitryConfig
from circuitry.cli.runtime_shim import RunRequest, run, validate
from circuitry.evals.file import is_evals

from .documents import ask, branch, each, group, prompt, shell, text, write

DOCUMENT = {
    "interface": {"inputs": {"mail": {"type": "string"}}},
    "effects": [
        prompt("leaving"),
        group("later", text("note"), shell("pay")),
        text("note"),
        each("passes", text("inside")),
        {"name": "child", "type": "use", "path": "child.yml"},
    ],
}
CHILD = {"effects": [text("result")], "interface": {"outputs": {"out": "prime.result.value"}}}
GOOD = """\
of: doc.yml
stand_ins:
  pay: paid
cases:
  - name: one
    expect: "true"
"""


def _mistakes(tmp_path: Path, evals: str, document: Any = DOCUMENT) -> str:
    write(tmp_path, "doc.yml", document)
    write(tmp_path, "child.yml", CHILD)
    report = validate(write(tmp_path, "doc.evals.yml", evals), config=CircuitryConfig())
    assert report["ok"] is (not report["errors"])
    problems = [each["message"] for each in report["problems"] if each["severity"] == "error"]
    assert problems == report["errors"]
    return "\n".join(report["errors"])


def test_a_good_file(tmp_path: Path) -> None:
    assert _mistakes(tmp_path, GOOD) == ""


@pytest.mark.parametrize(
    ("change", "line", "says"),
    [
        (("cases:", "untill: note\ncases:"), 4, "'untill' was unexpected) — did you mean 'until'?"),
        (("doc.yml", "nothing.yml"), 1, "nothing.yml can't be read: No such file or directory"),
        (("doc.yml", "doc.evals.yml"), 1, "doc.evals.yml is no orchestration"),
        (('"true"', "3"), 6, "cases[0].expect: 3 is not of type 'string', 'array'"),
        (('"true"', "[]"), 6, "cases[0].expect"),
        (('"true"', '["true", "state.prime. =="]'), 6, "expression does not parse"),
        (('"true"', '"prime.note.value == 1"'), 6, "write 'state.prime'"),
        (('"true"', '"state.prime.nothing.value == 1"'), 6, "there is no step 'nothing'"),
        (('"true"', '"state.prime.later.nott.value == 1"'), 6, "there is no step 'later.nott'"),
        (('"true"', '"state.prime.leavin.value == 1"'), 6, "'leavin' — did you mean 'leaving'?"),
        (('"true"', '"state.prime.note.valeu == 1"'), 6, "did you mean 'note.value'?"),
        (('"true"', '"has(state.prime.later.nothing)"'), 6, "there is no step 'later.nothing'"),
        (('"true"', '"state.prime.later.pay.sum == 1"'), 6, "later.pay has a stand-in"),
        (('"true"', '"state.prime.child.result.value == 1"'), 6, "child has outputs"),
        (('"true"', '"true"\n  - {name: one, expect: "true"}'), 7, "there is another case 'one'"),
        (('"true"', '"true"\n    inputs: {mail: &a [*a]}'), 7, "inputs.mail: this can't be written"),
        (('"true"', '"true"\n    inputs: {mail: .nan}'), 7, "inputs.mail: this can't be written"),
        (('"true"', '"true"\n    inputs: {3: x}'), 7, "3 is no name"),
        (('"true"', '"true"\n    stand_ins: {leavin: 1}'), 7, "'leavin' — did you mean 'leaving'?"),
        (("  pay: paid", "  pay: paid\n  prime.pay: 1"), 4, "'prime.pay' — did you mean 'pay'?"),
        (("  pay: paid", "  pay: paid\n  latr.pay: 1"), 4, "'latr.pay' — did you mean 'later.pay'?"),
        (("cases:", "runs: [pay]\ncases:"), 4, "'pay' has a stand-in, so it doesn't run"),
        (("cases:", "runs: [nothing]\ncases:"), 4, "runs[0]: there is no step 'nothing'"),
        (("cases:", "until: nothing\ncases:"), 4, "until: there is no step 'nothing'"),
        (("cases:", "until: note\ncases:"), 4, "write one of prime.later.note, prime.note"),
        (("cases:", "repeat: 0\ncases:"), 4, "repeat: 0 is less than the minimum of 1"),
        (("cases:", "enough: 90\ncases:"), 4, "enough: 90 is greater than the maximum of 1"),
        (("cases:", "enough: .nan\ncases:"), 4, "enough: nan is no share"),
        (("cases:", "cases:\ncases:"), 5, "cases"),
    ],
)  # fmt: skip
def test_a_mistake_is_said_at_its_line(
    tmp_path: Path, change: tuple[str, str], line: int, says: str
) -> None:
    found = _mistakes(tmp_path, GOOD.replace(*change))
    assert says in found
    if change[1] != "cases:\ncases:":
        assert re.search(rf"^doc\.evals\.yml:{line}: ", found, re.MULTILINE), found


def test_an_input_that_the_document_doesnt_have(tmp_path: Path) -> None:
    evals = GOOD + "    inputs: {male: x}\n"
    found = _mistakes(tmp_path, evals)
    assert found == (
        "doc.evals.yml:7: cases[0].inputs: doc.yml has no input 'male' — did you mean 'mail'?"
    )
    assert _mistakes(tmp_path, GOOD + "    inputs: {mail: x}\n") == ""


@pytest.mark.parametrize(
    ("template", "is_wrong"),
    [("{{input.text}}", True), ("{{input.txt}} {{input.text}}", False), ("{{#input}}x{{/input}}", False)],
)  # fmt: skip
def test_an_input_of_a_document_that_declares_none(
    tmp_path: Path, template: str, is_wrong: bool
) -> None:
    document = {"effects": [prompt("leaving", template=template), shell("pay")]}
    found = _mistakes(tmp_path, GOOD + "    inputs: {txt: x}\n", document)
    assert ("has no input 'txt' — did you mean 'text'?" in found) is is_wrong, found


def test_mistakes_that_dont_depend_on_each_other_are_said_together(tmp_path: Path) -> None:
    evals = """\
of: doc.yml
until: leavin
stand_ins: {paid: 1}
cases:
  - name: one
    inputs: {male: x}
    expect: ["state.prime.nothing.value == 1", "1 =="]
"""
    lines = _mistakes(tmp_path, evals).splitlines()
    numbers = [line.split(":")[1] for line in lines if line.startswith("doc.evals.yml:")]
    assert numbers == ["2", "3", "6", "7", "7"], lines


def test_a_condition_on_what_comes_after_the_end(tmp_path: Path) -> None:
    evals = GOOD.replace('"true"', '"state.prime.note.value == 1"') + "until: leaving\n"
    assert "the runs end before 'note'" in _mistakes(tmp_path, evals)


@pytest.mark.parametrize(
    "path",
    ["leaving.value.result", "later.note.value", "passes.iter_1.inside.value", "passes.last.inside",
     "passes.value", "child.value.out", "note.meta.error"],
)  # fmt: skip
def test_what_a_run_can_have_is_no_mistake(tmp_path: Path, path: str) -> None:
    assert _mistakes(tmp_path, GOOD.replace('"true"', f'"state.prime.{path} == 1"')) == ""


def test_every_step_without_its_stand_in_is_said_at_once(tmp_path: Path) -> None:
    document = {
        "effects": [
            ask("approve"), text("pay"), group("g", shell("pay")),
            {"name": "look", "type": "tool", "provider": "http", "params": {"url": "http://x"}},
        ]
    }  # fmt: skip
    found = _mistakes(tmp_path, GOOD.replace("stand_ins:\n  pay: paid\n", ""), document)
    lines = [line.split() for line in found.splitlines()]
    assert ["approve:", '""', "#", "asks", "a", "person"] in lines
    assert ["g.pay:", '""', "#", "shell"] in lines
    assert ["look:", '""', "#", "http"] in lines
    assert "runs: [approve]" in found


def test_a_stand_in_of_one_case_is_none_for_the_others(tmp_path: Path) -> None:
    evals = {
        "of": "doc.yml",
        "cases": [
            {"name": "one", "expect": "true", "stand_ins": {"pay": 1}},
            {"name": "two", "expect": "true"},
        ],
    }
    assert "pay:" in _mistakes(tmp_path, yaml.safe_dump(evals))


def test_a_condition_without_a_name_has_to_get_one(tmp_path: Path) -> None:
    document = {"effects": [branch(None, [], [], mode="decision")]}
    found = _mistakes(tmp_path, GOOD.replace("stand_ins:\n  pay: paid\n", ""), document)
    assert "has no name. Name it in the document" in found


def test_the_mistakes_of_the_document_are_said(tmp_path: Path) -> None:
    found = _mistakes(tmp_path, GOOD, {"effects": [{"type": "prompt", "name": "a", "tmplate": "x"}]})
    assert found.startswith("doc.evals.yml:1: of: doc.yml has mistakes:")
    assert "'tmplate'" in found


def test_a_run_of_it_names_the_command(tmp_path: Path) -> None:
    path = write(tmp_path, "doc.evals.yml", GOOD)
    result = run(RunRequest(path, None, None, dry_run=False, validate_only=False))
    assert not result.began
    assert "cof eval doc.evals.yml" in (result.error or "")


def test_only_a_file_with_cases_is_one() -> None:
    assert is_evals({"of": 1, "cases": 2})
    assert not is_evals({"of": 1, "cases": 2, "effects": []})
    assert not is_evals({"of": 1}) and not is_evals([]) and not is_evals(None)


VALUES: list[Any] = [
    None, True, 0, -3, 7, 1.5, float("nan"), float("inf"), "", "x", "pay", "prime.", ".", "a..b",
    "state.prime.note.value == 'x'", "\ud800", "{{x}}", [], {}, [None], [[]], ["pay", 3], {"pay": None},
    {1: 2}, {None: 3}, {"": ""}, {"name": "x", "expect": "true"}, [{"name": "x", "expect": "true"}],
    [{"name": [], "expect": {}}], [{"name": "x", "expect": "true", "inputs": [], "stand_ins": 3}],
]  # fmt: skip
KEYS = ["of", "cases", "stand_ins", "runs", "until", "repeat", "enough", "models", "expect", "x", 3]


@pytest.mark.parametrize("seed", range(6))
def test_made_up_files_never_end_in_a_crash(tmp_path: Path, seed: int) -> None:
    dice = random.Random(seed)
    write(tmp_path, "doc.yml", DOCUMENT)
    write(tmp_path, "child.yml", CHILD)
    for _ in range(40):
        evals: dict[Any, Any] = {**yaml.safe_load(GOOD)}
        for _change in range(dice.randint(1, 3)):
            target = dice.choice([evals, *(c for c in _cases(evals) if isinstance(c, dict))])
            target[dice.choice([*KEYS, "name", "inputs"])] = dice.choice(VALUES)
        report = validate(
            write(tmp_path, "doc.evals.yml", yaml.dump(evals, allow_unicode=False)),
            config=CircuitryConfig(),
        )
        assert isinstance(report["ok"], bool)
        assert "Traceback" not in "\n".join(report["errors"])
        assert report["ok"] is (not report["errors"]), evals


def _cases(evals: dict[Any, Any]) -> list[Any]:
    cases = evals.get("cases")
    return cases if isinstance(cases, list) else []
