"""The docs name every place that an answer to an `ask` step can come from.

`answered_from` in `oscilloscope-core` has words for each of them. The bundled
copies of the docs are compared with these by their own tests.
"""

from __future__ import annotations

import re
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[2]
QUESTIONS = ROOT / "oscilloscope/crates/oscilloscope-core/src/questions.rs"


def _known() -> set[str]:
    source = QUESTIONS.read_text(encoding="utf-8")
    body = source.split("pub fn answered_from(", 1)[1].split("\n}\n", 1)[0]
    return set(re.findall(r'^\s+"([^"]+)" =>', body, re.MULTILINE))


@pytest.mark.parametrize(
    ("page", "begins", "ends"),
    [
        ("docs/plugins/ask.md", "- **`from`** is ", "\n- "),
        ("docs/orchestration-reference.md", "`from` says where the answer came from: ", ". `waited_ms`"),
    ],
)
def test_every_source_of_an_answer_is_listed(page: str, begins: str, ends: str) -> None:
    text = (ROOT / page).read_text(encoding="utf-8")
    assert text.count(begins) == 1
    listed = text.split(begins, 1)[1].split(ends, 1)[0]
    names = set(re.findall(r"`([^`]+)`", listed)) - {"--answers"}
    assert {"osi", "studio", "terminal"} <= _known()
    assert names == _known()


def test_the_introduction_to_ask_names_every_program_that_answers() -> None:
    text = (ROOT / "docs/plugins/ask.md").read_text(encoding="utf-8")
    introduction = text.split("```", 1)[0]
    for program in ("`cof answer`", "`osi`", "Circuitry Studio"):
        assert program in introduction
