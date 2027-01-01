#!/usr/bin/env python3
"""``electricity/tests/golden/paused_runs.json``: runs that were put aside, what has become
of their folders since, and why each can't go on, in the words of ``cof answer``
(``cli.paused_run.why_not``). ``electricity``'s own test says the same of each. ``<work>``
stands for the folder of the run.

Usage: python electricity/scripts/generate_paused_runs.py [--check]
"""

from __future__ import annotations

import json
import sys
import tempfile
from pathlib import Path
from typing import Any

from circuitry.ask.folder import WaitingRun
from circuitry.cli.orchestration_loader import load_orchestration_file
from circuitry.cli.paused_run import why_not
from circuitry.core.prompt_compose import document_content_digest

GOLDEN = Path(__file__).resolve().parents[1] / "crates/electricity/tests/golden/paused_runs.json"
DOCUMENT = "effects:\n  - {type: prompt, name: draft, template: {file: prompt.txt}}\n"
FILES = {"doc.yml": DOCUMENT, "prompt.txt": "Hello"}
ARGUMENTS = {"orchestration": "doc.yml"}

#: The variables that runs had. Nobody has those of ``NOT_SET``, and everybody has ``PATH``.
NOT_SET = ("PAUSED_RUN_A", "PAUSED_RUN_B")
VARIABLES = {
    "a variable isn't set any more": [NOT_SET[0], "PATH"],
    "two variables aren't set any more": [*NOT_SET, "PATH"],
    "its variable is set": ["PATH"],
}
#: What the folder has now, None if it has gone, and what repeats the run.
CASES: dict[str, tuple[dict[str, str] | None, dict[str, Any]]] = {
    "as it was": (FILES, ARGUMENTS),
    "the document has changed": ({**FILES, "doc.yml": DOCUMENT + "# more\n"}, ARGUMENTS),
    "a prompt of it has changed": ({**FILES, "prompt.txt": "Bye"}, ARGUMENTS),
    "the document can't be read any more": ({**FILES, "doc.yml": "effects: ["}, ARGUMENTS),
    "the document has gone": ({"prompt.txt": "Hello"}, ARGUMENTS),
    "the folder has gone": (None, ARGUMENTS),
    "nobody saved how to repeat it": (FILES, {}),
    "another text stood for the document": (
        {**FILES, "doc.yml": DOCUMENT + "# more\n"},
        {**ARGUMENTS, "as": "other.yml"},
    ),
    **dict.fromkeys(VARIABLES, (FILES, ARGUMENTS)),
}


def cases() -> list[dict[str, Any]]:
    found = []
    for name, (files, arguments) in CASES.items():
        with tempfile.TemporaryDirectory() as around:
            work = Path(around).resolve() / "work"
            work.mkdir()
            for file, text in FILES.items():
                (work / file).write_text(text, encoding="utf-8")
            document = work / "doc.yml"
            digest = document_content_digest(document, load_orchestration_file(document), confinement_root=work)
            for file in FILES:
                (work / file).unlink()
            work.rmdir()
            if files is not None:
                work.mkdir()
                for file, text in files.items():
                    (work / file).write_text(text, encoding="utf-8")
            about = {"run_id": "1f0c2a9b-77", "arguments": arguments, "document_hash": digest}
            about |= {"variables": VARIABLES[name]} if name in VARIABLES else {}
            run = WaitingRun(work, {**about, "cwd": str(work)}, [], True)
            why = why_not(run)
            why = None if why is None else why.replace(str(work), "<work>")
            found.append({"case": name, "files": files, "run": about, "why_not": why})
    return found


def main() -> int:
    text = json.dumps(cases(), indent=1, ensure_ascii=False) + "\n"
    if "--check" not in sys.argv[1:]:
        GOLDEN.write_text(text, encoding="utf-8")
    elif not GOLDEN.exists() or GOLDEN.read_text(encoding="utf-8") != text:
        print(f"{GOLDEN.name} is out of date: run {Path(__file__).name}")
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
