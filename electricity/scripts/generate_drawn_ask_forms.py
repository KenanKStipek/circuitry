#!/usr/bin/env python3
"""``tests/ask/drawn.json``: forms of the ``ask`` tool, keys, and what the drawn form
looks like after each one, as ``cof`` draws it. ``electricity-ask/tests/golden/
random_drawn.json``: random keys in random forms, with a number that stands for each
look. Both engines' tests read both.

Usage: python electricity/scripts/generate_drawn_ask_forms.py [--check]
       ... --seed 7 --forms 5000 --out FILE [--whole]   (then
       ELECTRICITY_ASK_DRAWN=FILE cargo test -p electricity-ask)
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import sys
from datetime import date
from pathlib import Path
from typing import Any

from circuitry.ask.cells import one_line_as_it_is, width
from circuitry.ask.drawn import Clock, DrawnForm, Key, Line, answered, put_off
from circuitry.ask.form import check_answer, read_form

ROOT = Path(__file__).resolve().parents[2]
DRAWN = ROOT / "tests/ask/drawn.json"
GOLDEN = ROOT / "electricity/crates/electricity-ask/tests/golden/random_drawn.json"
TODAY = date(2026, 12, 28)

OPTIONS = [
    {"value": "publish", "label": "Publish", "description": "Tags the version and uploads the files. It can't be undone."},
    {"value": "change", "label": "Change Something", "description": "The model writes them again, and asks once more."},
    {"value": "stop", "label": "Stop Here", "description": "Nothing is published. The draft stays in the run."},
]
DETAILS = (
    "## 0.5\n\nA run can ask you now. The tool `ask` shows a form and waits for the answer,\n"
    "in the terminal, in osi and in the Studio, and across a restart of the computer.\n\n"
    "- `cof answer` lists the runs that wait for you.\n- What you have answered is never asked again.\n"
    + "\n".join(f"- Line {number}" for number in range(6))
)
_CHANGE = {"when": "what == 'change'", "page": "What to Change"}
RELEASE: dict[str, Any] = {
    "title": "Release notes for 0.5",
    "details": DETAILS,
    "countdown": True,
    "fields": {
        "what": {"question": "What should happen with these notes?", "options": OPTIONS, "other": True,
                 "default": "stop", "page": "What Now"},
        "change": {"question": "What should the model change?", "lines": 4, **_CHANGE},
        "tone": {"question": "Tone", "options": ["As It Is", "Plainer", "Friendlier"], "default": "Plainer", **_CHANGE},
        "words": {"question": "Words, about", "type": "integer", "min": 40, "max": 300, "default": 120, **_CHANGE},
        "sections": {"question": "Sections", "type": "array", "options": ["New", "Fixed", "Thanks", "Upgrading"],
                     "default": ["New", "Fixed"], **_CHANGE},
        "on": {"question": "Release on", "format": "date", "default": "2026-12-30", **_CHANGE},
        "draft": {"question": "Show me the draft", "type": "boolean", "default": True, **_CHANGE},
    },
}
PREVIEWS = [
    {"value": "a", "label": "First", "preview": "\n".join(f"line {number}\tof it" for number in range(30))},
    {"value": "b", "label": "Second", "preview": "short"},
    "c",
]
PAGE: dict[str, Any] = {
    "title": "Page 12",
    "details": "\n".join(f"Line {number} of the page, which somebody reads before they say what is wrong with it." for number in range(1, 71)),
    "fields": {
        "wrong": {"question": "What is wrong with it?", "lines": 20, "required": False},
        "apply": {"question": "Changes", "type": "array", "options": ["Shorter", "In the present tense"], "required": False},
    },
}
CITIES = ["Zürich", "Genève", "Basel", "Bern", "Lausanne", "Winterthur", "Luzern", "St. Gallen", "Lugano", "Biel"]


def text(typed: str) -> list[str]:
    return ["text", typed]


def paste(pasted: str) -> list[str]:
    return ["paste", pasted]


def typing(typed: str) -> list[Any]:
    return [text(char) for char in typed]


def one(**params: Any) -> dict[str, Any]:
    return {"question": "Which?", **params}


_SAID = "Say in the first line what it is for: a run that stops and asks before it publishes something. The list can be shorter"
WIDE_TEXT = "漢字かな交じり文 éä 👩🏽‍🚀🇨🇭✌️ end"

#: Params, the size, and what somebody does: a key, or a mapping for anything else.
FORMS: list[tuple[dict[str, Any], tuple[int, int], list[Any]]] = [
    *(
        (RELEASE, size, [text("2"), {"clock": [78, 3558000, True, True]}, paste(_SAID), "tab", "right", "left", "down",
                         *["right"] * 3, "tab", "right", "right", text(" "), "tab", "end", "backspace", text("1"), "tab",
                         text(" "), "enter", {"clock": [125, None, False, True]}, "shift+tab", "tab", "enter"])
        for size in ((100, 38), (80, 22), (60, 14))
    ),
    (RELEASE, (80, 22), [text("v"), "down", "page-down", "end", text("v"), "up", "down", "down", *typing("Bqk"),
                         "backspace", "left", text("x"), "home", text("v"), "enter", "enter"]),
    (RELEASE, (80, 22), ["up", "enter", "enter", "enter", "tab", "tab", "enter", "tab", "enter", "esc"]),
    (one(), (80, 22), ["enter", *typing("ab c"), "word-left", text("x"), "delete-word", "delete", "delete-line", "enter",
                       paste("a\nb\tc\x1b[31m"), "enter"]),
    (one(), (80, 22), [{"ctrl_c": "Quit"}]),
    (one(default="x", details=DETAILS), (80, 22), ["page-down", text(" "), "page-up", "home", "esc", "enter"]),
    (one(lines=3), (60, 14), [paste("first line\r\nsecond " + "word " * 20), "up", "up", "up", "end", "down", "down",
                              "newline", text("x"), "newline", "newline", "newline", "home", "up", "backspace", "ctrl+g",
                              {"not_edited": "There is no editor \x1b[2Jnope."}, "ctrl+g",
                              {"edited": "from the\teditor\x07\nsecond\n\n"}, "enter"]),
    (one(lines=2, default=WIDE_TEXT * 2), (60, 14), ["left"] * 7 + ["backspace", "up", "right", "delete", "enter"]),
    (one(default=WIDE_TEXT * 2), (44, 14), ["left"] * 9 + ["home", *["right"] * 14, "delete", "enter"]),
    (one(options=["publish", "stop"]), (80, 22), ["down", "up", "down", "down", "enter"]),
    (one(options=["publish", "stop"]), (80, 22), [text("3"), text("x"), text("2")]),
    (one(options=["a", "b"], other=True), (80, 22), [text("3"), *typing("1v"), "left", text(" "), "up", "down", "enter"]),
    (one(options=["a", "b"], other=True, default="mine"), (80, 22), ["backspace", *["backspace"] * 3, "enter", text("x"), "enter"]),
    (one(options=[3, 2, 1]), (80, 22), [text("1"), "down", "enter"]),
    (one(options=PREVIEWS), (100, 30), [text("v"), text("v"), "down", "down", "enter"]),
    (one(options=PREVIEWS), (80, 22), [text("v"), "esc", "down", "down", "enter"]),
    (one(options=CITIES), (80, 22), [*typing("ü"), "down", "down", "backspace", *["down"] * 9, *typing("zz"), "enter",
                                    "backspace", "backspace", "enter"]),
    (one(options=CITIES, type="array", other=True, min=2, max=3), (80, 22),
     [text(" "), "down", text(" "), text("g"), text(" "), "backspace", *["down"] * 9, *typing("my own"), "down",
      *typing("2"), "enter", "delete-line", "enter"]),
    ({"fields": {"a": {"options": CITIES, "default": "Biel", "other": True}, "b": {"required": False}}}, (80, 22),
     [*typing("zü"), "tab", "shift+tab", *typing("rx"), "tab", "enter"]),
    (one(options=["a", "b", "c"], type="array", order=True, default=["c", "a"], other=True), (80, 22),
     ["alt+down", "alt+down", "alt+up", text(" "), text("1"), "down", *["down"] * 3, text("d"), "alt+up", "alt+up", "enter"]),
    (one(type="array", default=[1, "two"]), (80, 22), ["newline", *typing("three"), "enter"]),
    (one(type="integer"), (80, 22), ["enter", text("x"), "enter", "backspace", "right", "right", "left", *typing("00"), "enter"]),
    (one(type="number", min=0.5, max=3), (80, 22), ["right", "right", "right", "right", "left", *typing("9"), "enter", "left", "enter"]),
    (one(type="integer", min=-10, max=10, default=0), (60, 14), ["left"] * 12 + ["enter"]),
    (one(type="boolean"), (80, 22), ["enter", text(" "), "right", "enter"]),
    (one(type="boolean", required=False), (80, 22), ["enter"]),
    (one(format="date"), (80, 22), [*typing("2026-12-2"), text("7"), "backspace", text("8"), "backspace", text("9"), "enter"]),
    (one(format="date-time", default="2027-02-28T10:00"), (80, 22), ["enter"]),
    (one(format="time"), (80, 22), [*typing("9:30"), "enter", "home", text("0"), "enter"]),
    (one(format="file"), (80, 22), ["tab", *typing("no"), "tab", "tab", "enter"]),
    (one(format="file"), (80, 22), [*typing("~/"), "tab", *typing("p"), "tab", "enter"]),
    (one(format="folder"), (80, 22), [*typing("x"), "tab", "enter", "backspace", "tab", "backspace", "enter"]),
    ({"title": "Two", "fields": {"a": {"question": "Name:"}, "b": {"type": "boolean"}, "c": {"required": False}}}, (80, 22),
     ["enter", *typing("x"), "enter", "enter", text(" "), "enter", "enter"]),
    ({"fields": {"a": {"when": "false"}}}, (80, 22), ["tab", "enter"]),
    ({"fields": {"a": {}, "b": {"when": "a == 'x' || a + '\x1b]0;t\x07\u202e'"}}}, (80, 22), [text("1"), "enter", {"refused": "it\x1b[2J has gone"}, "enter", "left", text("2"), "enter", "backspace"]),
    ({"fields": {f"f{number}": {"question": f"Question {number}", "required": False} for number in range(20)}}, (80, 22),
     [*["tab"] * 12, *["shift+tab"] * 8, *["down"] * 13, "enter"]),
    ({"fields": {f"f{number}": {"question": "Long " * 12, "default": "x" * 200, "page": f"Page {number}"} for number in range(9)}}, (60, 14),
     ["tab", "tab", "enter", *["tab"] * 6, "up", "up", "page-up", "down", "left", "right", "left", "enter"]),
    ({"title": "漢" * 60, "fields": {"a": {"question": "漢字" * 20, "default": "é" * 99}, "b": {"options": ["漢" * 50, "b"], "question": "?"}}}, (60, 14),
     ["tab", {"size": [40, 12]}, "down", {"size": [25, 9]}, {"size": [120, 48]}, "shift+tab", "enter", "enter"]),
    (one(options=CITIES, other=True, default="Lisbon"), (80, 22),
     ["up", *typing("zürx"), "backspace", "up", *typing("ba"), "delete-line", *typing("São Paulo"), "left", "backspace", "enter"]),
    (one(options=CITIES, type="array", order=True, other=True, default=["Lisbon", "Bern"]), (80, 22),
     ["down", *typing("ge"), text(" "), paste("Porto"), "delete-line", "up", *typing("Oslo"), "alt+up", "enter"]),
    (one(options=CITIES, type="array", other=True), (80, 22),
     [*typing("gen"), text(" "), *typing("ber"), text(" "), *typing("gen"), text(" "), *typing("ol"), text(" "), "enter"]),
    *(
        (PAGE, size, [text("x"), *["newline"] * 3, paste("word " * 60), *["newline"] * 20, "up", "page-down", "end", "esc",
                      "delete-line", "tab", text("v"), text("v"), {"size": [80, 22]}, "enter"])
        for size in ((110, 58), (110, 38), (80, 22), (60, 14))
    ),
    ({**PAGE, "details": DETAILS}, (110, 58), ["tab", {"not_edited": "No."}, "enter"]),
]

#: As FORMS, with what somebody has answered before the form changed.
CHANGED: list[tuple[dict[str, Any], tuple[int, int], Any, list[Any]]] = [
    (RELEASE, (80, 22), {"what": "change", "change": "Shorter", "tone": "Louder", "words": 90, "sections": ["Thanks", "New"],
                     "on": None, "draft": False}, ["enter", "tab", "tab", "tab", "enter"]),
    (one(options=["a", "b"], other=True, default="a"), (80, 22), "mine", ["enter"]),
    (one(options=["a", "b"], default="a"), (80, 22), "mine", ["enter"]),
    (one(type="boolean", required=False, default=True), (80, 22), False, ["enter"]),
]


def _module(path: Path) -> Any:
    spec = importlib.util.spec_from_file_location(path.stem.replace("-", "_"), path)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def number_of(lines: list[Line]) -> str:
    """FNV-1a of what is drawn."""
    found = 0xCBF29CE484222325
    for byte in "\n".join("\x1f".join(f"{style}\x1e{shown}" for shown, style in line) for line in lines).encode():
        found = (found ^ byte) * 0x100000001B3 % 2**64
    return f"{found:016x}"


def drawn(params: dict[str, Any], size: tuple[int, int], does: list[Any], *, by_model: bool = False, disk: Any, whole: bool,
          filled_in: Any = None) -> dict[str, Any] | None:
    made = read_form(params, step="go", places=disk)
    if made.form is None:
        return None
    question = {"path": "prime.notes.iter_0.approve", "document": "release.yml", "by_model": by_model, "form": made.form.data}
    if filled_in is not None:
        question["filled_in"] = filled_in
    form = DrawnForm(question, size=size, today=TODAY, places=disk)
    clock = [42, made.form.countdown_ms, False, True]
    before: list[Line] = []

    def look() -> dict[str, Any]:
        nonlocal before
        lines = form.lines(Clock(*clock))
        assert len(lines) <= size[1], (params, size)
        for line in lines:
            shown = "".join(part for part, _style in line)
            assert width(shown) <= size[0] and one_line_as_it_is(shown) == shown, (params, size, shown)
        if not whole:
            return {"look": number_of(lines)}
        new = {str(at): line for at, line in enumerate(lines) if at >= len(before) or before[at] != line}
        before = lines
        return {"count": len(lines), "new": new}

    entry: dict[str, Any] = {"params": params, "question": question, "size": size, "clock": list(clock), "first": look(), "steps": []}
    for each in does:
        did, step = "something", each
        if isinstance(each, dict):
            [(what, given)] = each.items()
            if what == "clock":
                clock = given
            elif what == "size":
                size = tuple(given)
                form.resize(size)
            elif what == "edited":
                assert form.text_to_edit() is not None
                form.edited(given)
            elif what == "ctrl_c":
                form.ctrl_c_does(given)
            elif what == "not_edited":
                form.not_edited(given)
            else:
                form.refused(given)
        else:
            key = Key(each) if isinstance(each, str) else Key(*each)
            result = form.key(key)
            did, step = result.kind, {"key": each}
            if did == "answer":
                value, problems = check_answer(made.form.data, result.answer, places=disk)
                assert problems == [], (params, problems)
                entry["steps"].append({**step, "did": did, "answer": result.answer})
                entry["said"] = answered(question["path"], made.form.data, value, source="osi", wide=60)
                break
        entry["steps"].append({**step, "did": did, **look()})
    entry["put_off"] = put_off(question["path"], how="cof answer 1f0c2a9b")
    return entry


NAMES = ["enter", "newline", "tab", "shift+tab", "up", "down", "left", "right", "home", "end", "page-up", "page-down",
         "alt+up", "alt+down", "word-left", "word-right", "backspace", "delete", "delete-word", "delete-line", "esc", "ctrl+g"]
OFTEN = ["enter", "tab", "down", "right", "up", "left", "backspace"]
TEXTS = ["1", "2", "3", "9", " ", "v", "p", "a", "-", ".", "é", "漢", "👍🏽", "́", "\u202e", "2026-12-30", "notes.md", "x" * 70]


def random_keys(maker: Any) -> list[Any]:
    r = maker.r
    keys: list[Any] = []
    for _ in range(r.randint(5, 30)):
        pick = r.random()
        if pick < 0.4:
            keys.append(r.choice(OFTEN))
        elif pick < 0.55:
            keys.append(r.choice(NAMES))
        elif pick < 0.9:
            keys.append(text(r.choice(TEXTS)))
        elif pick < 0.96:
            keys.append(paste(r.choice(["a\r\nb\tc", "one two three four " * 9, "\n\n", "x\x1b[2J", "12"])))
        else:
            keys.append({"size": [r.randint(20, 140), r.randint(8, 50)]})
    return keys


def corpus(entries: list[dict[str, Any]], module: Any) -> str:
    head = json.dumps({"files": module.FILES, "folders": module.FOLDERS, "home": module.HOME, "today": str(TODAY)})[1:-1]
    return f'{{{head}, "forms": [\n' + ",\n".join(json.dumps(entry) for entry in entries) + "\n]}\n"


def recorded() -> str:
    module = _module(ROOT / "scripts/generate-ask-forms.py")
    disk = module.Disk()
    entries = [drawn(*each, by_model=at % 5 == 4, disk=disk, whole=True) for at, each in enumerate(FORMS)]
    entries += [drawn(params, size, does, disk=disk, whole=True, filled_in=before) for params, size, before, does in CHANGED]
    assert None not in entries
    return corpus([each for each in entries if each is not None], module)


def at_random(seed: int, forms: int, *, whole: bool = False) -> str:
    module = _module(ROOT / "scripts/generate-ask-forms.py")
    maker = _module(ROOT / "electricity/scripts/generate_random_ask_forms.py").Maker(seed)
    entries: list[dict[str, Any]] = []
    while len(entries) < forms:
        params, size = maker.params(), (maker.r.randint(30, 130), maker.r.randint(10, 45))
        entry = drawn(params, size, random_keys(maker), by_model=maker.sometimes(0.2), disk=module.Disk(), whole=whole)
        if entry is not None:
            entries.append(entry)
    return corpus(entries, module)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="say if a file is stale, and write nothing")
    parser.add_argument("--seed", type=int, default=1052)
    parser.add_argument("--forms", type=int, default=300)
    parser.add_argument("--out", type=Path)
    parser.add_argument("--whole", action="store_true", help="with --out: every look, not a number for it")
    args = parser.parse_args()
    if args.out is not None:
        args.out.write_text(at_random(args.seed, args.forms, whole=args.whole), encoding="utf-8")
        return 0
    stale = 0
    for file, made in ((DRAWN, recorded()), (GOLDEN, at_random(args.seed, args.forms))):
        if not args.check:
            file.write_text(made, encoding="utf-8")
        elif not file.exists() or file.read_text(encoding="utf-8") != made:
            print(f"stale: {file.relative_to(ROOT)}", file=sys.stderr)
            stale = 1
    return stale


if __name__ == "__main__":
    raise SystemExit(main())
