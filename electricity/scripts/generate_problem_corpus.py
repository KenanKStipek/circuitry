#!/usr/bin/env python3
"""What `cof check --json` gives as `problems`, for `electricity-compiler`'s
`tests/problem_corpus.rs` to compare with its own `inspect` (issue #1024).

The documents: the bundled ones, `tests/inspect/documents`, those of the
compile, compose and load corpora (named here, written out there), and one for
each kind of problem from `tests/core/problem_cases.py`, and some there that use
others. A place is
`line:column@byte` of its start and end, from 0. `codes` is the one list of
codes and what they mean, which electricity's own list and its documentation
are compared with too.

Must be run with Python 3.11 (`actions/setup-python` 3.11 in CI). Usage:
    python3 generate_problem_corpus.py [--check]
"""

from __future__ import annotations

import sys
import tempfile
from pathlib import Path
from typing import Any

sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tests" / "core"))

import generate_compiler_compile_corpus
import generate_compiler_compose_corpus
import generate_compiler_load_corpus
from _compiler_corpus import _IsolatedRun, _materialize, render_corpus, write_or_check
from problem_cases import CASES, USED_DOCUMENTS, file_name

from circuitry.cli.runtime_shim import validate
from circuitry.core.finding import PROBLEM_CODES
from circuitry.recorders.old_form import OLD_WAY

ELECTRICITY = Path(__file__).resolve().parent.parent
ROOT = ELECTRICITY.parent
CRATE = ELECTRICITY / "crates" / "electricity-compiler"
OUTPUT = CRATE / "tests" / "golden" / "problems.json"

FOLDERS = [ROOT / "src" / "circuitry" / "curation", CRATE / "tests" / "inspect" / "documents"]
CORPORA = {
    "compile": generate_compiler_compile_corpus.CASES,
    "compose": generate_compiler_compose_corpus.CASES,
    "load": generate_compiler_load_corpus.CASES,
}


def place(span: dict[str, Any] | None) -> str | None:
    if span is None:
        return None
    start, end = (f"{at['line']}:{at['column']}@{at['offset']}" for at in (span["start"], span["end"]))
    return f"{start}-{end}"


def problems(path: Path) -> list[dict[str, Any]]:
    report = validate(path, skip_preflight=True, trust_document=True)
    return [
        {
            **problem,
            "span": place(problem["span"]),
            "fix": problem["fix"] and [place(problem["fix"]["span"]), problem["fix"]["text"]],
        }
        for problem in report["problems"]
        # electricity runs nothing that names a recorder, in the old form or the new one:
        # that is what it says of such a document, and not how to write it.
        if OLD_WAY not in problem["message"]
    ]


def in_a_folder(files: dict[str, Any], entry: str) -> dict[str, Any] | None:
    with tempfile.TemporaryDirectory(prefix="electricity-problem-corpus-") as tmp:
        root = Path(tmp).resolve()
        _materialize(files, root)
        with _IsolatedRun(root):
            try:
                return {"problems": problems(root / entry), "_root": str(root)}
            except (OSError, UnicodeDecodeError):
                return None  # No text, so nothing to show a problem in.


def main() -> int:
    documents: list[dict[str, Any]] = []
    for folder in FOLDERS:
        for path in sorted(folder.rglob("*.yml")):
            with tempfile.TemporaryDirectory() as tmp, _IsolatedRun(Path(tmp)):
                name = str(path.relative_to(ROOT))
                documents.append({"file": name, "problems": problems(path), "_root": str(ROOT)})
    for corpus, cases in CORPORA.items():
        documents.extend(
            {"case": [corpus, case["name"]], **found}
            for case in cases
            if (found := in_a_folder(case["files"], case["entry"]))
        )
    for name, (text, *_) in CASES.items():
        entry = file_name(text)
        found = in_a_folder({entry: text}, entry)
        assert found is not None, name
        documents.append({"name": name, "entry": entry, "text": text, **found})
    for name, (files, entry) in USED_DOCUMENTS.items():
        found = in_a_folder(files, entry)
        assert found is not None and found["problems"], name
        documents.append({"name": name, "entry": entry, "files": files, **found})
    codes = {"codes": PROBLEM_CODES, "_root": str(ROOT)}
    text = render_corpus([codes, *documents])
    return write_or_check(OUTPUT, text, check="--check" in sys.argv[1:])


if __name__ == "__main__":
    raise SystemExit(main())
