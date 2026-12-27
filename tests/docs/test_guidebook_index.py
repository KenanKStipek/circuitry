"""The guidebook's index leads to places that are there, and reads like an index.

Each entry of `docs/guidebook/index-entries.yml` names a piece of a chapter's
text. Who changes that text changes the entry, too; the first test says which.
"""

from __future__ import annotations

import importlib
import re
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path("scripts").resolve()))
index = importlib.import_module("guidebook.index")

GUIDEBOOK = Path("docs/guidebook")
ENTRIES = index.load(GUIDEBOOK / "index-entries.yml")
CHAPTERS = {path.stem: path.read_text(encoding="utf-8") for path in GUIDEBOOK.glob("*.md")}


def _load(tmp_path: Path, text: str) -> list:
    path = tmp_path / "entries.yml"
    path.write_text(text, encoding="utf-8")
    return index.load(path)


def test_every_place_of_the_index_is_in_its_chapter_once() -> None:
    assert index.problems(ENTRIES, CHAPTERS) == []


def test_the_index_has_as_many_entries_as_a_reader_can_use() -> None:
    assert 250 <= len(ENTRIES) <= 450


@pytest.mark.parametrize(
    ("entry", "problem"),
    [
        ("{term: a, at: [[one, gone]]}", "one: 0 times in its text: gone"),
        ("{term: a, at: [[one, twice]]}", "one: 2 times in its text: twice"),
        ("{term: a, at: [[one, Heading]]}", "one: 0 times in its text: Heading"),
        ("{term: a, at: [[one, code]]}", "one: 0 times in its text: code"),
        ("{term: a, at: [[two, once]]}", "two: no such chapter"),
        ("{term: a, see: [b]}", "a: no entry b"),
        ("{term: a, at: [[one, once]], also: [b]}", "a: no entry b"),
        ("{term: a}", "a: leads nowhere"),
        ("{term: a, see: [a], at: [[one, once]]}", "a: has a `see` and more"),
    ],
)
def test_an_entry_that_leads_nowhere_is_a_problem(tmp_path: Path, entry: str, problem: str) -> None:
    text = "# Heading\n\ntwice, once, twice\n\n```\ncode\n```\n"
    assert index.problems(_load(tmp_path, f"- {entry}\n"), {"one": text}) == [problem]


def test_an_entry_that_is_there_twice_is_a_problem(tmp_path: Path) -> None:
    entries = _load(tmp_path, "- {term: a, at: [[one, once]]}\n- {term: a, at: [[one, once]]}\n")
    assert index.problems(entries, {"one": "once"}) == ["a: twice in the index"]


def test_the_index_is_sorted_as_people_look_things_up(tmp_path: Path) -> None:
    terms = ["`--resume`", "retries", "`{{...}}`", "`_loop_index`", "loops", "'\"No adapter resolved\"'", "`.env`"]
    entries = _load(tmp_path, "".join(f"- term: {t if t[0] == chr(39) else repr(t)}\n" for t in terms))
    assert [(index.letter(entry), entry.term) for entry in entries] == [
        ("Signs", "`{{...}}`"),
        ("E", "`.env`"),
        ("L", "`_loop_index`"),
        ("L", "loops"),
        ("N", '"No adapter resolved"'),
        ("R", "`--resume`"),
        ("R", "retries"),
    ]


def test_a_mark_does_not_change_the_text() -> None:
    places = index.places_by_chapter(ENTRIES)
    for chapter, text in CHAPTERS.items():
        marked = index.mark(text, places.get(chapter, []))
        assert index.MARK.sub("", marked) == text
        assert len(marked) - len(text) == len(places.get(chapter, []))
    assert index.split_marks("ab") == ["a", 0, 5, "b"]


SMALL = """
- term: "`retries`"
  at: [[one, x], [two, y], [one, z]]
  sub: [{term: of a "tool", at: [[front, x]]}]
  also: [errors]
- {term: errors, at: [[two, x]]}
- {term: again, see: ["`retries`"]}
"""


def test_the_index_of_a_pdf(tmp_path: Path) -> None:
    """The place that explains an entry comes first in the file; its page is bold if there are more."""
    entries = _load(tmp_path, SMALL)
    pages = {0: "12", 1: "9", 2: "12", 3: "xvii", 4: "3"}
    written = index.to_latex(entries, pages, str, lambda code: f"<{code}>")
    assert written.splitlines() == [
        r"\ixletter{A}",
        r"\ixentry{again, \emph{see} <retries>}",
        r"\ixletter{E}",
        r"\ixentry{errors, \ixpage{4}{3}}",
        r"\ixletter{R}",
        r"\ixentry{<retries>, \ixpage{1}{9}, \ixmain{0}{12}. \emph{See also} errors}",
        r"\ixsub{of a “tool”, \ixpage{3}{xvii}}",
    ]


def test_the_index_of_the_epub(tmp_path: Path) -> None:
    label = {"front": "front", "one": "1", "two": "2"}
    lines = index.to_markdown(_load(tmp_path, SMALL), label).splitlines()
    assert "- `retries`, [**1**](#ix0), [2](#ix1). *See also* errors" in lines
    assert "    - of a “tool”, [front](#ix3)" in lines
    assert "- again, *see* `retries`" in lines


def test_roman_pages_come_first() -> None:
    pages = ["10", "2", "xix", "iv", "vii", "ix"]
    assert sorted(pages, key=index._page_key) == ["iv", "vii", "ix", "xix", "2", "10"]


def test_code_in_the_index_is_what_a_chapter_marks_as_code() -> None:
    """An option or a field stands between backticks, so that it gets the code's face."""
    plain = [re.sub(r"`[^`]*`|\"[^\"]*\"", "", entry.term) for entry in index.walk(ENTRIES)]
    assert [term for term in plain if re.search(r"--\w|\w_\w|\{", term)] == []
