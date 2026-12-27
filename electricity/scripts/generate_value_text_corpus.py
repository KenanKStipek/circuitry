#!/usr/bin/env python3
"""Generates `crates/electricity/tests/golden/value_texts.json`, the random
documents of `tests/core/value_text_documents.py`, whose `inline:` children get
values that look like tags once YAML has read them (#1096), and what each child
gives in Circuitry: nothing in it was read by a value.

Usage:
    python scripts/generate_value_text_corpus.py           # write the file
    python scripts/generate_value_text_corpus.py --check   # exit 1 if it is stale
"""

from __future__ import annotations

import json
import logging
import sys
from pathlib import Path

from _run_corpus import write_or_check

from circuitry.core.compiler import compile_orchestration
from circuitry.core.dynamic import DynamicRuntime
from circuitry.core.store import Store

ELECTRICITY = Path(__file__).resolve().parents[1]
OUTPUT = ELECTRICITY / "crates" / "electricity" / "tests" / "golden" / "value_texts.json"
SEEDS = range(40)

sys.path.insert(0, str(ELECTRICITY.parent / "tests" / "core"))

from value_text_documents import SECRET, value_text_document  # noqa: E402


class _NoAdapter:
    name = "none"


def main() -> int:
    logging.disable(logging.CRITICAL)
    lines = []
    for seed in SEEDS:
        document = value_text_document(seed)
        inputs = {name: one["default"] for name, one in document["interface"]["inputs"].items()}
        store = Store({"input": inputs})
        compiled = compile_orchestration(orch=document)
        DynamicRuntime(compiled, adapter=_NoAdapter(), model="m").execute(store=store)
        children = [effect["name"] for effect in document["effects"]]
        expected = {name: store.state["prime"][name]["value"] for name in children}
        if SECRET in json.dumps(expected):
            raise SystemExit(f"seed {seed}: a value was run as a template")
        case = {"document": document, "expected": expected}
        lines.append(json.dumps(case, ensure_ascii=False, separators=(",", ":")))
    text = "[\n" + ",\n".join(lines) + "\n]\n"
    return 0 if write_or_check(OUTPUT, text, check="--check" in sys.argv[1:]) else 1


if __name__ == "__main__":
    raise SystemExit(main())
