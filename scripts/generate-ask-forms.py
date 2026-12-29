#!/usr/bin/env python3
"""``tests/ask/forms.json``: forms of the ``ask`` tool and answers to them, with
what ``cof`` makes of each. electricity's tests read the same file.

Usage: python scripts/generate-ask-forms.py [--check]
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Any

from circuitry.ask.form import Problem, check_answer, read_form
from circuitry.core.tool import param_reference

ROOT = Path(__file__).resolve().parents[1]
CORPUS = ROOT / "tests" / "ask" / "forms.json"

FILES = ["notes.md", "/h/me/plan.md"]
FOLDERS = ["out", "/h/me/work"]
HOME = "/h/me"

PUBLISH: dict[str, Any] = {
    "title": "Release notes",
    "countdown": "2h",
    "fields": {
        "what": {
            "question": "What should happen?",
            "options": [
                {"value": "publish", "label": "Publish", "description": "Uploads the files."},
                {"value": "change", "label": "Change Something"},
                {"value": "stop", "label": "Stop Here", "preview": "Nothing\n\tis published."},
            ],
            "default": "stop",
        },
        "change": {"question": "What should change?", "lines": 4, "when": "what == 'change'"},
        "why": {"required": False, "when": "change != null && change.contains('x')", "page": "More"},
    },
}


def one(**params: Any) -> dict[str, Any]:
    return {"question": "Which?", **params}


#: Params, each with the answers to try (none for a form that is wrong).
FORMS: list[tuple[dict[str, Any], list[Any]]] = [
    ({}, []),
    ({"title": "Only a title"}, []),
    ({"question": ""}, []),
    ({"question": "\u202e \x07"}, []),
    ({"question": 5}, []),
    ({"question": True}, []),
    ({"question": "a", "fields": {"b": {}}}, []),
    ({"question": "a", "feilds": {"b": {}}, "optoins": [1], "wholly": 1}, []),
    ({"title": "t", "fields": {"a": {}}, "type": "string"}, []),
    (one(when="true", page="x"), []),
    ({"fields": []}, []),
    ({"fields": {}}, []),
    ({"fields": {f"f{index}": {} for index in range(101)}}, []),
    ({"fields": {"1a": {}, "a-b": {}, "ok": 3, "fine": None}}, []),
    ({"fields": {"a": {"qestion": "x", "defualt": 1, "colour": 2}}}, []),
    (
        {"title": "a\x1b[31mb\n c\u202e", "question": " two\r\nlines ", "details": "a\r\nb\tc\x07\u2066"},
        ["x", "", "  ", None, 5, True, ["x"], {"a": 1}],
    ),
    (one(options=["publish", "change", "stop"]), ["publish", "Publish", " stop ", "chnage", "no", 1, None, ""]),
    (one(options=["publish", "stop"], other=True), ["STOP", " something else", 3, ""]),
    (one(options=[{"value": "a", "label": "B"}, {"value": "b", "label": "A"}]), ["a", "A", "B", "b"]),
    (one(options=[f"o{index}" for index in range(12)]), ["x"]),
    (one(options=[f"o{index}" for index in range(1001)]), []),
    (one(options=[]), []),
    (one(options="a, b"), []),
    (one(options=[None, [], {}, "", 1.5]), []),
    (one(options=[{"label": "a"}, {"value": "x", "lable": "X", "label": True}]), []),
    (one(options=["a", "b", "a", {"value": "b"}]), []),
    (one(options=[True, False, "later"]), []),
    (one(options=[True, False], type="string"), []),
    (one(options=[1, "two"]), []),
    (one(options=["a"], type="integer"), []),
    (one(options=[1, 1.0, 2.5]), [1, 1.0, "1", "1.0", "2.5", 2.50, True, 3, "3", "x"]),
    (one(options=[1, 2], other=True, min=1, max=9), [1, "2", 7, "7", 10, 0, "x", 2.5, 2.0]),
    (one(options=[True, {"value": False, "label": "Not now"}]), [True, "yes", "not NOW", "off", 1, "x"]),
    (one(type="integer"), [5, "5", " 1_000 ", "١٢", "1.5", 1.5, 5.0, True, "", "x" * 100, "-3", "1__0"]),
    (one(type="number", min=0.5, max="3"), [1, "2.5", "1e0", 0, 4, "nan", "inf", "x", False]),
    (one(type="boolean"), [True, "yes", " No ", "ON", "0", "maybe", 1, None]),
    (one(type="boolean", default="yes"), []),
    (one(type="integer", min=3, max=2), []),
    (one(type="integer", min="a", max=1.5), []),
    (one(min=1, order=True, other=True, lines=0), []),
    (one(options=["a"], lines=3, format="date"), []),
    (one(lines=51), []),
    (one(lines="6", required=False), ["x", "", None]),
    (one(lines=[], required="yes", other=1), []),
    (one(type="strin"), []),
    (one(type="password"), []),
    (one(type=3), []),
    (one(format="secret"), []),
    (one(format="date_time"), []),
    (one(format="colour"), []),
    (one(format=1), []),
    (one(format="date"), ["2026-12-30", " 2026-12-30 ", "2026-02-30", "0000-01-01", "2024-02-29", "30.12.2026"]),
    (one(format="time"), ["14:30", "24:00", "9:30", "14:60", 870]),
    (one(format="time", default=870), []),
    (one(format="date-time"), ["2026-12-30T14:30", "2026-12-30 14:30", "2026-12-30", "2026-12-30t14:30"]),
    (one(format="file"), ["notes.md", "~/plan.md", "nothing.md", "out", "~/nothing"]),
    (one(format="folder"), ["out", "~/work", "notes.md", "nothing"]),
    (one(format="file", default="nothing.md"), []),
    (
        one(type="array", options=["New", "Fixed", "Old", "a, b"]),
        ["Fixed, new", "a, b", ["Old", "New"], '["Old", "New"]', "[1", "[Old]", [], "", None, 3,
         ["New", "new"], ["New", ""], ["x"], ["New", 3]],
    ),
    (one(type="array", options=["a", "b", "c"], order=True, other=True), ["c, a", "c, x, a", ["b", "zz"]]),
    (one(type="array", options=["a", "b", "c"], other=True), ["x, c, a"]),
    (one(type="array", options=[1, 2, 3], min=2, max=2), ["1, 2", [3, 1], [1], [1, 2, 3], ["x", 1]]),
    (one(type="array", options=["a"], min=2), []),
    (one(type="array", min=0), []),
    (one(type="array"), ["a, b,,", [1, "x", True, 2.5], [[1]], [None], '[1, "b"]', "{}"]),
    (one(type="array", required=False, min=2), [[], "", ["a"], ["a", "b"], None]),
    (one(type="array", default=["a", "b"], options=["b", "a"]), []),
    (one(type="array", default="a, c", options=["b", "a"]), []),
    (one(default="stop", options=["publish"]), []),
    (one(default=""), [""]),
    (one(default=5), []),
    (one(type="integer", default="7"), ["8"]),
    (one(countdown=True), []),
    (one(countdown=False), []),
    (one(countdown=""), []),
    (one(countdown=20), []),
    (one(countdown="20"), []),
    (one(countdown="1.5"), []),
    (one(countdown="90s"), []),
    (one(countdown=" 1d2h3m4s "), []),
    (one(countdown="1h 30m"), []),
    (one(countdown="0m"), []),
    (one(countdown="366d"), []),
    (one(countdown=["1h"]), []),
    ({"countdown": "true", "question": "x", "title": "  "}, []),
    (
        PUBLISH,
        [
            {},
            {"what": "publish"},
            {"what": "change", "change": "Shorter, please."},
            {"what": "change", "change": "x", "why": "because"},
            {"what": "change"},
            {"what": "publish", "change": "x"},
            {"waht": "publish", "change": "x"},
            {"what": "nope", "change": "x"},
            {"what": None},
            "publish",
            ["publish"],
            None,
        ],
    ),
    ({"fields": {"a": {}, "b": {"when": "a = 'x'"}}}, []),
    ({"fields": {"a": {}, "b": {"when": "c == 'x'"}, "c": {}}}, []),
    ({"fields": {"what": {}, "b": {"when": "waht == 'x' && b == 'y'"}}}, []),
    ({"fields": {"a": {}, "b": {"when": ""}, "c": {"when": True}}}, []),
    ({"fields": {"in": {}, "b": {"when": "in == 'x'"}}}, []),
    ({"fields": {"a": {}, "b": {"when": "a"}, "c": {"when": "b == null"}}}, [{"a": "x"}, {"a": "x", "c": 1}]),
    (
        {
            "fields": {
                "n": {"type": "integer", "required": False},
                "b": {"when": "n > 3"},
                "tags": {"type": "array", "required": False},
                "c": {"when": "'x' in tags || size(tags) > 2"},
                "size": {"required": False},
                "d": {"when": "size == 'big'", "default": "D"},
            }
        },
        [{"n": 5, "b": "x"}, {"n": 2}, {}, {"n": 1, "tags": "x", "c": "y"}, {"n": 1, "size": "big"}],
    ),
    # What is only known when the step runs.
    (one(options={"from": "prime.list.value"}), []),
    (one(options={"from": "prime.list.value"}, default="a"), []),
    (one(options=["{{prime.a.value}}", "b"], default="c"), []),
    (one(options=["b"], default="{{prime.a.value}}"), []),
    (one(type="integer", min="{{input.low}}", default=3), []),
    ({"title": "{{input.x}}", "fields": {"from": "input.fields"}}, []),
    ({"fields": {"a": {"from": "input.a"}, "b": {"when": "a == 'x'"}, "c": {}}}, []),
    ({"fields": {"a": {"default": "{{input.a}}"}, "b": {"when": "a == 'x'"}, "c": {"lable": "{{x}}"}}}, []),
    ({"fields": {"a": {"default": "y"}, "b": {"when": "a == 'x'"}, "c": {"when": "a == 'y'"}}}, []),
]


class Disk:
    def kind(self, path: str) -> Any:
        return "file" if path in FILES else "folder" if path in FOLDERS else None

    def home(self) -> str:
        return HOME


def known_later(value: Any) -> bool:
    return param_reference(value) is not None or (isinstance(value, str) and "{{" in value)


def _problems(problems: list[Problem]) -> list[dict[str, Any]]:
    return [{k: v for k, v in vars(problem).items() if v is not None} for problem in problems]


def looked_at(params: dict[str, Any], answers: list[Any]) -> dict[str, Any]:
    """One entry of the corpus: the form as ``cof check`` sees it and as the
    run makes it, and each answer to it."""
    entry: dict[str, Any] = {"params": params}
    checked = read_form(params, step="go", is_open=known_later)
    entry["check"] = {"errors": _problems(checked.problems), "without_default": checked.without_default}
    made = read_form(params, step="go", places=Disk())
    if made.form is None:
        entry["errors"] = _problems(made.problems)
        return entry
    entry["form"] = made.form.data
    if made.form.countdown_ms is not None:
        entry["countdown_ms"] = made.form.countdown_ms
    entry["answers"] = []
    for answer in answers:
        value, problems = check_answer(made.form.data, answer, places=Disk())
        result = {"errors": _problems(problems)} if problems else {"value": value}
        entry["answers"].append({"answer": answer, **result})
    return entry


def corpus() -> str:
    forms = [looked_at(params, answers) for params, answers in FORMS]
    whole = {"files": FILES, "folders": FOLDERS, "home": HOME}
    head = json.dumps(whole, ensure_ascii=True)[1:-1]
    lines = ",\n".join(json.dumps(entry, ensure_ascii=True) for entry in forms)
    return f'{{{head}, "forms": [\n{lines}\n]}}\n'


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="say if the file is stale, and write nothing")
    check = parser.parse_args().check
    made = corpus()
    if check:
        if CORPUS.exists() and CORPUS.read_text(encoding="utf-8") == made:
            return 0
        print(f"stale: {CORPUS.relative_to(ROOT)} (run python {Path(__file__).name})", file=sys.stderr)
        return 1
    CORPUS.parent.mkdir(parents=True, exist_ok=True)
    CORPUS.write_text(made, encoding="utf-8")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
