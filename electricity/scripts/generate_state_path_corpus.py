#!/usr/bin/env python3
"""Generates `crates/electricity/tests/golden/state_paths.json`, the random
documents of `tests/core/state_path_documents.py` whose steps read each other
by full path (#1095), and what each of the readers in them must get.

What is expected comes from the rule and from neither engine. Circuitry's own
tests run the same documents.

Usage:
    python scripts/generate_state_path_corpus.py           # write the file
    python scripts/generate_state_path_corpus.py --check   # exit 1 if it is stale
"""

from __future__ import annotations

import json
import sys
from pathlib import Path

from _run_corpus import write_or_check

ELECTRICITY = Path(__file__).resolve().parents[1]
OUTPUT = ELECTRICITY / "crates" / "electricity" / "tests" / "golden" / "state_paths.json"
SEEDS = range(100)

sys.path.insert(0, str(ELECTRICITY.parent / "tests" / "core"))

from state_path_documents import document  # noqa: E402


def main() -> int:
    lines = []
    for seed in SEEDS:
        definition, expected = document(seed)
        case = {"document": definition, "expected": expected}
        lines.append(json.dumps(case, ensure_ascii=False, separators=(",", ":")))
    text = "[\n" + ",\n".join(lines) + "\n]\n"
    return 0 if write_or_check(OUTPUT, text, check="--check" in sys.argv[1:]) else 1


if __name__ == "__main__":
    raise SystemExit(main())
