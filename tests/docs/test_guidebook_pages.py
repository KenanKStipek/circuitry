"""From pandoc's reading of the guidebook to LaTeX: code, tables, and links on paper.

`scripts/guidebook/pages.py` works on pandoc's JSON, so these tests need neither pandoc nor LaTeX.
"""

from __future__ import annotations

import importlib
import json
import re
import sys
from pathlib import Path
from typing import Any

import pytest

sys.path.insert(0, str(Path("scripts").resolve()))
pages = importlib.import_module("guidebook.pages")
pictures = importlib.import_module("guidebook.pictures")

REPOSITORY = "https://example.com/blob/main/"


def _str(text: str) -> dict[str, Any]:
    return {"t": "Str", "c": text}


def _code(text: str) -> dict[str, Any]:
    return {"t": "Code", "c": [["", [], []], text]}


def _link(url: str, *inlines: dict[str, Any]) -> dict[str, Any]:
    return {"t": "Link", "c": [["", [], []], list(inlines), [url, ""]]}


def _para(*inlines: dict[str, Any]) -> dict[str, Any]:
    return {"t": "Para", "c": list(inlines)}


def _for_pages(*blocks: dict[str, Any], paper: bool = False, hidden: list[str] | None = None) -> list[dict[str, Any]]:
    hidden = [] if hidden is None else hidden
    made = pages.for_pages({"blocks": list(blocks)}, hidden, pictures=str, repository=REPOSITORY, paper=paper)
    return made["blocks"]


def _text(block: dict[str, Any]) -> str:
    """The paragraph *block* as its text, with what is meant for LaTeX as it is."""
    return "".join(node["c"] if node["t"] == "Str" else node["c"][1] for node in block["c"])


@pytest.mark.parametrize(
    ("url", "text", "expected"),
    [
        ("#trust", "Trust", r"Trust (page~\pageref{trust})"),
        ("#trust", "chapter 12", "chapter 12"),
        ("#trust", "Part III", "Part III"),
        (REPOSITORY + "docs/tui.md#keys", "its page", r"its page (\code{docs/tui.md})"),
        (REPOSITORY + "docs/tui.md", "tui.md", "tui.md"),
        ("https://ollama.com/", "Ollama", r"Ollama (\code{ollama.com})"),
        ("https://ollama.com/", "ollama.com", "ollama.com"),
    ],
)
def test_a_link_on_paper_says_where_it_leads(url: str, text: str, expected: str) -> None:
    [block] = _for_pages(_para(_link(url, _str(text))), paper=True)
    assert _text(block) == expected


def test_a_file_is_named_once_in_a_section() -> None:
    link = _link(REPOSITORY + "a.md", _str("it"))
    heading = {"t": "Header", "c": [2, ["", [], []], [_str("Next")]]}
    first, again, _, later = _for_pages(_para(link), _para(link), heading, _para(link), paper=True)
    assert [_text(block) for block in (first, again, later)] == [r"it (\code{a.md})", "it", r"it (\code{a.md})"]


def test_on_the_screen_a_link_stays_one() -> None:
    link = _link("#trust", _str("Trust"))
    assert _for_pages(_para(link)) == [_para(link)]


def test_a_long_name_in_the_text_breaks_behind_a_sign_and_gets_no_hyphen() -> None:
    assert pages.latex_code("budget_tokens") == r"\code{budget\_\codebreak{}tokens}"
    assert pages.latex_code("max_depth") == r"\code{max\_depth}"
    # Never in front of the last two letters, and never between two signs.
    assert pages.latex_code("agent/tests-in.yml") == (
        r"\code{agent/\codebreak{}tests-{}\codebreak{}in.\codebreak{}yml}"
    )
    assert pages.latex_code("examples/some.md") == r"\code{examples/\codebreak{}some.md}"


def test_the_marks_of_the_index_become_commands() -> None:
    marked = _para(_str("ab"), _code("cof"))
    [block] = _for_pages(marked)
    assert _text(block) == r"a\ix{2}b\ix{1}\code{cof}"


def _shown(code: str, language: str) -> tuple[str, str]:
    """What pandoc gets to highlight, and what LaTeX gets in its place."""
    hidden: list[str] = []
    seen = pages._hide(code, language, hidden)
    return re.sub("[\U000f0000-\U000ffffd]", "@", seen), pages.show_hidden(seen, hidden)


def test_pandoc_does_not_highlight_templates() -> None:
    yaml = "template: |\n  Issue: {{input.issue}}\n\n  - one\nname: \"{{x}}\"\nexpr: >-\n  a: b\n"
    seen, shown = _shown(yaml, "yaml")
    assert seen == 'template: |\n  @\n\n  @\nname: "@"\nexpr: >-\n  @\n'
    assert r"  Issue: \TagTok{\{\{input.issue\}\}}" in shown
    assert "  -{} one\n" in shown
    assert _shown("a {{{x}}} b", "sh")[0] == "a @ b"


def test_a_table_that_fits_keeps_its_own_widths() -> None:
    assert pages.column_widths([["Key", "What"], ["`a`", "one thing"]]) is None


def test_the_first_column_of_a_table_is_not_wrapped() -> None:
    name = "`cloudflare-workers-ai`"
    widths = pages.column_widths([["Adapter", "What it does"], [name, "many words " * 20]])
    assert widths is not None
    assert widths[0] > pages.width(name)
    assert sum(widths) == pytest.approx(pages.TEXT_WIDTH - pages.COLUMN_SPACE)


def test_a_long_first_column_leaves_room_for_the_others() -> None:
    widths = pages.column_widths([["Option", "What it does"], ["--one of a few words " * 5, "many words " * 40]])
    assert widths is not None
    assert widths[0] < 0.4 * sum(widths)


def _table(*cells: str) -> dict[str, Any]:
    def row(texts: tuple[str, ...]) -> list[Any]:
        at = {"t": "AlignDefault"}
        return [["", [], []], [[["", [], []], at, 1, 1, [{"t": "Plain", "c": [_str(text)]}]] for text in texts]]

    nothing = ["", [], []]
    columns = [[{"t": "AlignDefault"}, {"t": "ColWidth", "c": 0.5}] for _ in cells]
    body = [nothing, 0, [], [row(cells)]]
    return {"t": "Table", "c": [nothing, [None, []], columns, [nothing, [row(cells)]], [body], [nothing, []]]}


def test_pandoc_gets_the_widths_as_parts_of_the_whole_table() -> None:
    [small] = _for_pages(_table("a", "b"))
    assert [width["t"] for _, width in small["c"][2]] == ["ColWidthDefault"] * 2
    before, wide, after = _for_pages(_table("a", "many words " * 20))
    assert sum(width["c"] for _, width in wide["c"][2]) == pytest.approx(1)
    assert r"\wrappedrows" in json.dumps(before["c"][1]).replace("\\\\", "\\")
    assert after["c"][1] == r"\endgroup"


SHAPE = Path("docs/assets/shape-of-the-language.svg").read_text(encoding="utf-8")


def test_the_legend_of_the_shape_says_what_the_page_shows() -> None:
    """It is drawn on black, where the base monads are the bright ones; the file for print has no colors."""
    screen, paper = (pictures.for_paper(SHAPE, gray=gray) for gray in (False, True))
    assert "bright" not in screen and "green" in screen
    assert not re.search("bright|green|purple|coral", paper)
    assert "bounded by max_iterations" in paper
