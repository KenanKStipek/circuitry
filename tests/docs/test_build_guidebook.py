"""scripts/build-guidebook.py puts the chapters together without changing their examples.

The book is one Markdown text before pandoc sees it, so these tests need
neither pandoc nor LaTeX.
"""

from __future__ import annotations

import importlib.util
import re
import subprocess
import sys
from pathlib import Path
from types import ModuleType

import pytest

SCRIPT = Path("scripts/build-guidebook.py")
CODE_BLOCK = re.compile(r"^```.*?^```$", re.MULTILINE | re.DOTALL)
HEADING = re.compile(r"^(#+) (.+?)(?: \{[#-].*\})?$", re.MULTILINE)


@pytest.fixture(scope="module")
def script() -> ModuleType:
    spec = importlib.util.spec_from_file_location("build_guidebook", SCRIPT)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _sources(script: ModuleType) -> list[Path]:
    return [
        script.GUIDEBOOK / name for name in [*script.chapters(), *script.APPENDICES]
    ]


def test_every_code_block_is_in_the_book_as_it_is_in_its_chapter(
    script: ModuleType,
) -> None:
    book = CODE_BLOCK.findall(script.assemble(None))
    blocks = [
        block
        for source in _sources(script)
        for block in CODE_BLOCK.findall(source.read_text(encoding="utf-8"))
    ]
    assert any(re.search(r"^# ", block, re.MULTILINE) for block in blocks), (
        "no comment to test on"
    )
    changed = [block for block in blocks if block not in book]
    assert not changed, (
        f"{len(changed)} code block(s) changed, the first one:\n{changed[0]}"
    )


def test_every_heading_is_one_level_down(script: ModuleType) -> None:
    book = HEADING.findall(CODE_BLOCK.sub("", script.assemble(None)))
    for source in _sources(script):
        text = CODE_BLOCK.sub("", source.read_text(encoding="utf-8"))
        for marks, title in HEADING.findall(text):
            assert ("#" + marks, title) in book, f"{source.name}: {marks} {title}"


@pytest.mark.parametrize(
    "block",
    [
        "```yaml\n# comment\n```\n",
        "~~~\n# comment\n~~~\n",
        "````md\n```\n# comment\n```\n# comment\n````\n",
        "```\n~~~\n# comment\n```\n",
    ],
    ids=["backticks", "tildes", "a longer fence", "another marker inside"],
)
def test_only_headings_outside_a_code_block_shift(
    script: ModuleType, block: str
) -> None:
    shifted = script._shift_headings(f"# Title\n\n{block}\n## Section\n")
    assert shifted == f"## Title\n\n{block}\n### Section\n"


def test_the_book_has_every_file_of_the_guidebook(script: ModuleType) -> None:
    used = {path.name for path in _sources(script)} | set(script.OPENINGS.values())
    files = {path.name for path in script.GUIDEBOOK.glob("*.md")}
    assert files - used == {script.FRONT, "README.md", "build.md"}


@pytest.mark.parametrize("for_epub", [False, True], ids=["pdf", "epub"])
def test_the_front_matter_stands_before_the_first_chapter(
    script: ModuleType, for_epub: bool
) -> None:
    book = script.assemble(None, for_epub=for_epub)
    before = book[: book.index("First run {#first-run}")]
    front = script.front_matter()
    for piece in ("acknowledgements", "preface"):
        for paragraph in front[piece].split("\n\n")[1:]:
            assert paragraph in before
    assert "<!--" not in before
    # The PDF has these before its contents.
    opening = before if for_epub else script._latex_front()
    assert front["dedication"].strip("*") in opening
    assert f"describes Circuitry {script.version()}." in opening


def test_part_two_begins_with_its_opening(script: ModuleType) -> None:
    book = script.assemble(None)
    part = book.index("\n# The machine steering itself\n")
    opening = book.index("\n## What Circuitry borrows from Gordon Pask {-}\n")
    assert book.index("\n## Errors {#errors}\n") < part < opening
    assert opening < book.index("\n## If {#if}\n")


def test_an_epub_has_the_numbers_that_the_text_uses(script: ModuleType) -> None:
    book = script.assemble(None, for_epub=True)
    for name in script.chapters():
        title = script._chapter_title((script.GUIDEBOOK / name).read_text("utf-8"))
        assert f"\n## {int(name[:2])}. {title} {{#" in book
    assert "\n# Part II. The machine steering itself\n" in book


def test_every_link_inside_the_book_has_its_heading(script: ModuleType) -> None:
    book = CODE_BLOCK.sub("", script.assemble(None))
    pinned = set(re.findall(r"\{#([\w-]+)\}$", book, re.MULTILINE))
    titles = {script._slug(title) for _, title in HEADING.findall(book)}
    links = set(re.findall(r"\]\(#([^)]+)\)", book))
    assert links and links <= pinned | titles


def test_a_chapter_s_picture_is_in_the_book_itself(script: ModuleType) -> None:
    chapter = (script.GUIDEBOOK / "03-dynamic.md").read_text(encoding="utf-8")
    [(caption, target)] = re.findall(r"!\[([^\]]+)\]\(([^)]+)\)", chapter)
    picture = (script.GUIDEBOOK / target).resolve()
    assert picture.is_file()
    assert f"![{caption}]({picture})" in script.assemble(None)


def test_the_appendices_from_the_code_are_up_to_date() -> None:
    run = subprocess.run(
        [sys.executable, "scripts/generate-guidebook-appendices.py", "--check"],
        capture_output=True,
        text=True,
        check=False,
    )
    assert run.returncode == 0, run.stderr
