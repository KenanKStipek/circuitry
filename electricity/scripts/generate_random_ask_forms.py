#!/usr/bin/env python3
"""``crates/electricity-ask/tests/golden/random_forms.json``: made-up forms of
the ``ask`` tool and answers to them, good and broken ones, with what ``cof``
makes of each. The seed is fixed, so the file is always the same.

Usage: python electricity/scripts/generate_random_ask_forms.py [--check]
       ... --seed 7 --forms 20000 --out FILE   (then
       ELECTRICITY_ASK_FORMS=FILE cargo test -p electricity-ask)
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import random
import sys
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[2]
GOLDEN = ROOT / "electricity/crates/electricity-ask/tests/golden/random_forms.json"

NAMES = ["a", "b", "what", "size", "int", "type", "in", "_x1", "min", "timestamp", "list", "has", "null", "1a"]
WORDS = ["publish", "Publish", "stop", "Stop Here", "a, b", "a", "", "  ", "yes", "no", "x" * 90, "ß", "İ", "ΑΣ",
         "\u202ea\x07b", "one\ntwo", "🚀".encode("utf-16", "surrogatepass").decode("utf-16"), "null"]
NUMBERS = [0, 1, 2, 3, -1, 1.0, 2.5, 7, 1e16, 1e-7, 2**63, 10**30, 100000.0]
NUMBER_TEXTS = ["1", "2", " 3 ", "1_0", "1__0", "2.5", "1e3", ".5", "5.", "+4", "-0", "١", "１", "inf", "nan", "0x1", "1e400"]
WHENS = ["{0} == 'publish'", "{0} != null", "{0}", "{0} > 1", "{0} == 1", "!({0} == 'a') && {1} == null", "size({0}) > 1",
         "'a' in {0}", "{0} in ['a', 'publish']", "{0}.startsWith('p')", "{0} == {1}", "{0} ==", "", "{0} == true",
         "[1, 2].exists(x, x == {0})", "{0} ? true : false", "has({0}.b)", "{0}[0] == 'a'", "true",
         "{0} == null || {0} == 'stop'", "nope == 1", "{0} >= 1.5", "{0} == 1.0"]
FORMATS = ["date", "time", "date-time", "file", "folder", "dates", "password", 3]
FORMATTED = ["2026-12-30", "2026-02-30", " 2024-02-29", "14:30", "24:00", "2026-12-30T14:30", "2026-12-30 14:30",
             "2026-12-30x14:30", "notes.md", "out", "~/plan.md", "~/work", "~", "٢026-12-30", "20é6-12-30"]
TYPES = ["string", "integer", "number", "boolean", "array", "int", "secret", "list", None, True]


def _corpus_module() -> Any:
    path = ROOT / "scripts" / "generate-ask-forms.py"
    spec = importlib.util.spec_from_file_location("generate_ask_forms", path)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class Maker:
    def __init__(self, seed: int) -> None:
        self.r = random.Random(seed)

    def sometimes(self, chance: float) -> bool:
        return self.r.random() < chance

    def scalar(self) -> Any:
        pool = self.r.choice([WORDS, WORDS, NUMBERS, NUMBER_TEXTS, [True, False], FORMATTED])
        return self.r.choice(pool)

    def anything(self) -> Any:
        if self.sometimes(0.8):
            return self.scalar()
        return self.r.choice([None, [], {}, [self.scalar(), self.scalar()], {"a": self.scalar()}, [[1]]])

    def options(self) -> Any:
        if self.sometimes(0.04):
            return self.anything()
        pool = self.r.choice([WORDS[:6], WORDS, NUMBERS, [True, False], [*WORDS, *NUMBERS, True]])
        values = self.r.sample(pool, self.r.randint(1, min(5, len(pool))))
        if self.sometimes(0.8):
            values = [v for v in values if not isinstance(v, str) or v.strip()] or ["a"]
        return [self.option(value) for value in values]

    def option(self, value: Any) -> Any:
        if self.sometimes(0.6):
            return value
        option = {"value": value}
        for key in ("label", "description", "preview", "lable"):
            if self.sometimes(0.03 if key == "lable" else 0.4):
                option[key] = self.r.choice(WORDS) if self.sometimes(0.95) else self.anything()
        return option

    def field(self, before: list[str] | None) -> dict[str, Any]:
        r = self.r
        field: dict[str, Any] = {}
        shape = r.choice(["text", "options", "number", "list", "boolean", "format", "wild"])
        if shape in ("options", "list") and self.sometimes(0.9):
            field["options"] = self.options()
            if self.sometimes(0.3):
                field["other"] = True
        if shape == "list":
            field["type"] = "array"
            if self.sometimes(0.3):
                field["order"] = self.sometimes(0.8)
        if shape == "number":
            field["type"] = r.choice(["integer", "number"])
        if shape == "boolean":
            field["type"] = "boolean"
        if shape == "format":
            field["format"] = r.choice(FORMATS)
        if shape in ("number", "list"):
            for key in ("min", "max"):
                if self.sometimes(0.3):
                    field[key] = r.choice([1, 2, 3, "1", 1.5, 0, "x"])
        if shape == "text" and self.sometimes(0.3):
            field["lines"] = r.choice([1, 4, "6", 50, 51, 0, 2.0])
        if shape == "wild":
            for key in ("type", "options", "other", "order", "lines", "min", "max", "format", "required", "page"):
                if self.sometimes(0.2):
                    field[key] = r.choice(TYPES) if key == "type" else self.anything()
        if self.sometimes(0.3):
            field["required"] = self.sometimes(0.2)
        if self.sometimes(0.35):
            field["default"] = self.answer(field)
        if self.sometimes(0.03):
            field[r.choice(["qestion", "defualt", "Options", "requird", "colour"])] = 1
        if before and self.sometimes(0.5):
            field["when"] = r.choice(WHENS).format(r.choice(before), r.choice(before))
        if before is not None and self.sometimes(0.1):
            field["page"] = r.choice(WORDS)
        if self.sometimes(0.08):
            key = r.choice(["options", "default", "min", "required", "when", "type", "format"])
            if before is not None or key != "when":
                field[key] = r.choice([{"from": "input.x"}, "{{input.x}}", {"from": "input.x", "default": 1}])
        return field

    def answer(self, field: dict[str, Any]) -> Any:
        """Often one that fits."""
        r = self.r
        options = field.get("options")
        if isinstance(options, list) and options and self.sometimes(0.8):
            named = [o.get(r.choice(["value", "label"]), "a") if isinstance(o, dict) else o for o in options]
            if field.get("type") == "array" and self.sometimes(0.9):
                some = r.sample(named, r.randint(0, len(named)))
                return some if self.sometimes(0.7) else ", ".join(str(one) for one in some)
            one = r.choice(named)
            return one.upper() if isinstance(one, str) and self.sometimes(0.2) else one
        if "format" in field and self.sometimes(0.9):
            return r.choice(FORMATTED)
        if field.get("type") in ("integer", "number") and self.sometimes(0.9):
            return r.choice([*NUMBERS, *NUMBER_TEXTS])
        if field.get("type") == "boolean" and self.sometimes(0.9):
            return r.choice([True, False, "yes", "NO", " on ", "t", "0", 1])
        return self.anything()

    def params(self) -> dict[str, Any]:
        r = self.r
        params: dict[str, Any] = {}
        if self.sometimes(0.2):
            params["title"] = r.choice(WORDS)
        if self.sometimes(0.2):
            params["details"] = r.choice(WORDS)
        if self.sometimes(0.15):
            params["countdown"] = r.choice([True, "20m", "1h30m", "5", "1d", "2x", "1m1h", "0s", 5, "9999999999s", "400d"])
        if self.sometimes(0.4):
            return {**params, "question": r.choice(WORDS[:6]), **self.field(None)}
        fields: dict[str, Any] = {}
        for name in r.sample(NAMES if self.sometimes(0.5) else NAMES[:5], r.randint(1, 5)):
            fields[name] = self.field(list(fields))
        return {**params, "fields": fields}

    def answers(self, params: dict[str, Any]) -> list[Any]:
        answers: list[Any] = []
        for _ in range(4):
            if "fields" not in params:
                answers.append(self.answer(params))
                continue
            given = {name: self.answer(field) for name, field in params["fields"].items() if self.sometimes(0.7)}
            if self.sometimes(0.05):
                given[self.r.choice(["whta", "zz", "sizes"])] = 1
            answers.append(given)
        return answers


def corpus(seed: int, forms: int) -> str:
    module, maker = _corpus_module(), Maker(seed)
    entries = []
    for _ in range(forms):
        params = maker.params()
        entries.append(module.looked_at(params, maker.answers(params)))
    head = json.dumps({"files": module.FILES, "folders": module.FOLDERS, "home": module.HOME})[1:-1]
    return f'{{{head}, "forms": [\n' + ",\n".join(json.dumps(entry) for entry in entries) + "\n]}\n"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="say if the file is stale, and write nothing")
    parser.add_argument("--seed", type=int, default=1052)
    parser.add_argument("--forms", type=int, default=800)
    parser.add_argument("--out", type=Path, default=GOLDEN)
    args = parser.parse_args()
    made = corpus(args.seed, args.forms)
    if args.check:
        if args.out.exists() and args.out.read_text(encoding="utf-8") == made:
            return 0
        print(f"stale: {args.out}", file=sys.stderr)
        return 1
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(made, encoding="utf-8")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
