#!/usr/bin/env python3
"""``tests/ask/forms.json``: forms of the ``ask`` tool and answers to them, with
what ``cof`` makes of each. ``tests/ask/plain.json``: the plain form of some of
them, line by line. electricity's tests read the same files.

Usage: python scripts/generate-ask-forms.py [--check]
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path
from typing import Any

from circuitry.ask.form import Problem, check_answer, read_form
from circuitry.ask.plain import PlainForm, has_its_answer, introduction
from circuitry.ask.step import known_when_it_runs

ROOT = Path(__file__).resolve().parents[1]
CORPUS = ROOT / "tests" / "ask" / "forms.json"
PLAIN = ROOT / "tests" / "ask" / "plain.json"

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
    (one(type="array", options=["a", "b"], other=True, default=["x", "y"]), ["y, a", []]),
    (one(type="array", options=["a", "b"], order=True, other=True, default=["x", "a"]), ["a, x"]),
    (one(type="array", options=[1, 2], order=True, other=True, default=[7, 1, 2.0]), [["1", 7]]),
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
    # Whether something is there has an answer, also on the way to it (#1198).
    (
        {
            "fields": {
                "a": {"required": False},
                "b": {"when": "a.part == null", "default": "B"},
                "c": {"when": "null != a['part'][0]", "default": "C"},
            }
        },
        [{}, {"a": None}, {"a": "x"}],
    ),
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


#: Params, and the lines that somebody types into the plain form of them.
TYPED: list[tuple[dict[str, Any], list[str]]] = [
    (one(), ["", "  ", "fine"]),
    (one(title="A title", details="\nOne line.\n\n\tAnother one.\n", required=False), [""]),
    (one(options=["publish", "stop"]), ["", "3", "0", "publsh", "2"]),
    (one(options=["publish", "stop"], default="stop"), ["PUBLISH"]),
    (one(options=["publish", "stop"], default="stop", required=False), ["-"]),
    (one(options=["publish", "stop"], default="stop", required=False), ["  "]),
    (one(options=["publish", "stop"], other=True), ["7", '"7"']),
    (one(options=["a", "b", "c"], other=True), ["0", "7 of them"]),
    (
        one(options=[{"value": "a", "label": "Both, always", "description": "The first."}, "b", "c"], type="array", max=2),
        ["1, 2, 3", "both, always"],
    ),
    (one(options=["a", "b", "c"], type="array", order=True, default=["c", "a"]), ["3 1"]),
    (one(options=["a", "b", "c"], type="array", other=True, min=2, max=2), ["1", "1, 1", "1,7", "7 1,", '1, "7"']),
    (one(options=["a", "b", "c"], type="array", other=True), ["c,, own , 1"]),
    (one(options=["a", "b", "c"], type="array"), [" , ", "4", "2 3"]),
    (one(options=["a", "b"], type="array", required=False), [""]),
    (one(options=["a", "b"], type="array", required=False, default="a"), ['["b"]']),
    (one(type="array", default=["A battery lasts two years.", "It is light."]), [""]),
    (one(type="array", default=["one entry", "another"]), [""]),
    (one(type="array", default=["1,5", "2"]), [""]),
    (one(type="array", default=["1.5", "2"]), [""]),
    (one(options=[3, 2, 1]), ["1"]),
    (one(options=[{"value": 10, "label": "ten"}, {"value": 20, "label": "twenty"}], type="array"), ["ten, 20"]),
    (one(options=[{"value": "x", "label": "1"}, {"value": "y", "preview": "a\n\n  b\n"}], default="x"), [""]),
    (one(options=[True, False]), ["2"]),
    (one(type="boolean", default=False), ["maybe", ""]),
    (one(type="integer", min=1, max=5, default=3), ["9", "x", "2.5", "4"]),
    (one(type="number", min=0.5), ["0.1", "1e3"]),
    (one(type="integer", max=5), ["6", "5"]),
    (one(type="array"), ["", "a, 2"]),
    (one(type="array", min=2), ["a", "[1, true]"]),
    (one(lines=4), ["first \\", "\\", "x"]),
    (one(lines=4, default="one\ntwo"), ["\\", "more"]),
    (one(default="x" * 90), [""]),
    (one(format="date"), ["tomorrow", " 2026-12-30 "]),
    (one(format="time"), ["9:30", "09:30"]),
    (one(format="date-time"), ["2026-12-30 14:30"]),
    (one(format="file"), ["nothing.md", "out", "~/plan.md"]),
    (one(format="folder", default="out"), [""]),
    (one(countdown="1h30m"), ["x"]),
    (one(countdown="90s", default="x"), [""]),
    (PUBLISH, [""]),
    (PUBLISH, ["2", "Shorter,\\", "please.", "4", "nobody", "2", "", "2", "extra", "why not", ""]),
    (PUBLISH, ["2", "Shorter", "1", "publish"]),
    (one(options=["x" * 90, "y"]), ["1"]),
    ({"fields": {name: {"lines": 2} for name in ("what", "tone", "note")}}, ["Kürzer, bitte. " * 3, "x" * 30, "y" * 31, ""]),
    ({"title": "Two", "fields": {"a": {"question": "Name:"}, "b": {"type": "boolean"}}}, ["x", "y", "2", "", ""]),
    ({"fields": {"a": {"when": "false"}}}, ["x"]),
    ({"fields": {"n": {"type": "integer"}, "b": {"when": "n > 1 ? true : n"}}}, ["1", "", "1", "2", "b", ""]),
]

#: What somebody has answered before the form changed, and what is typed then.
CHANGED: list[tuple[dict[str, Any], Any, list[str]]] = [
    (PUBLISH, {"what": "change", "change": "Shorter", "gone": 1}, [""]),
    (PUBLISH, {"what": "nothing of these", "change": "Shorter"}, ["2", ""]),
    (one(options=["publish", "stop"], default="stop"), "publish", ["1", "2"]),
    (one(options=["publish", "stop"], default="stop"), {"what": "publish"}, [""]),
    (one(type="integer", max=5), 7, ["5"]),
    (one(format="file"), "notes.md", [""]),
]


class Disk:
    def kind(self, path: str) -> Any:
        return "file" if path in FILES else "folder" if path in FOLDERS else None

    def home(self) -> str:
        return HOME

    def inside(self, folder: str) -> list[tuple[str, bool]]:
        """In no order, as on a disk."""
        within = [(path, path in FOLDERS) for path in [*reversed(FILES), *FOLDERS]]
        folder = folder.rstrip("/")
        return [(path.rpartition("/")[2], is_folder) for path, is_folder in within if path.rpartition("/")[0] == folder]


def _problems(problems: list[Problem]) -> list[dict[str, Any]]:
    return [{k: v for k, v in vars(problem).items() if v is not None} for problem in problems]


def looked_at(params: dict[str, Any], answers: list[Any]) -> dict[str, Any]:
    """One entry of the corpus: the form as ``cof check`` sees it and as the
    run makes it, and each answer to it."""
    entry: dict[str, Any] = {"params": params}
    checked = read_form(params, step="go", is_open=known_when_it_runs)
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


def typed(params: dict[str, Any], lines: list[str], *, by_model: bool = False, filled_in: Any = None) -> dict[str, Any]:
    """The plain form of *params*, and what it says to each of *lines*."""
    made = read_form(params, step="go", places=Disk())
    assert made.form is not None, made.problems
    question = {"path": "prime.go", "document": "doc.yml", "by_model": by_model, "form": made.form.data}
    if made.form.countdown_ms is not None:
        question["countdown_ms"] = made.form.countdown_ms
    if filled_in is not None:
        question["filled_in"] = filled_in
    plain = PlainForm(made.form.data, places=Disk(), filled_in=filled_in)
    shown = introduction(question, how="Ctrl-D puts it off.", places=Disk()) + plain.asked()
    entry: dict[str, Any] = {"params": params, "question": question, "shown": shown, "lines": []}
    for line in lines:
        assert "answer" not in entry, (params, line)
        reply = plain.take(line)
        entry["lines"].append([line, reply.text])
        if reply.is_answered:
            value, problems = check_answer(made.form.data, reply.answer, places=Disk())
            assert problems == []
            entry |= {"answer": reply.answer, "said": has_its_answer("prime.go", made.form.data, value)}
    entry["again"] = plain.asked()
    return entry


def corpus() -> str:
    return _written([looked_at(params, answers) for params, answers in FORMS])


def plain_corpus() -> str:
    first = [typed(params, lines, by_model=at == 1) for at, (params, lines) in enumerate(TYPED)]
    return _written([*first, *(typed(params, lines, filled_in=before) for params, before, lines in CHANGED)])


def _written(forms: list[dict[str, Any]]) -> str:
    whole = {"files": FILES, "folders": FOLDERS, "home": HOME}
    head = json.dumps(whole, ensure_ascii=True)[1:-1]
    lines = ",\n".join(json.dumps(entry, ensure_ascii=True) for entry in forms)
    return f'{{{head}, "forms": [\n{lines}\n]}}\n'


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="say if the file is stale, and write nothing")
    check = parser.parse_args().check
    stale = 0
    for file, made in ((CORPUS, corpus()), (PLAIN, plain_corpus())):
        if not check:
            file.write_text(made, encoding="utf-8")
        elif not file.exists() or file.read_text(encoding="utf-8") != made:
            print(f"stale: {file.relative_to(ROOT)} (run python {Path(__file__).name})", file=sys.stderr)
            stale = 1
    return stale


if __name__ == "__main__":
    raise SystemExit(main())
