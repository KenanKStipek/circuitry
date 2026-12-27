"""scripts/build-guidebook.py puts the chapters together without changing their examples.

The book is one Markdown text before pandoc sees it, so these tests need
neither pandoc nor LaTeX.
"""

from __future__ import annotations

import importlib.util
import json
import re
import shutil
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
    book = CODE_BLOCK.findall(script.assemble())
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
    book = HEADING.findall(CODE_BLOCK.sub("", script.assemble()))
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
    book = script.assemble(for_epub=for_epub)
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
    book = script.assemble()
    part = book.index("\n# The machine steering itself\n")
    opening = book.index("\n## What Circuitry borrows from Gordon Pask {-}\n")
    assert book.index("\n## Errors {#errors}\n") < part < opening
    assert opening < book.index("\n## If {#if}\n")


def test_an_epub_has_the_numbers_that_the_text_uses(script: ModuleType) -> None:
    book = script.assemble(for_epub=True)
    for name in script.chapters():
        title = script._chapter_title((script.GUIDEBOOK / name).read_text("utf-8"))
        assert f"\n## {int(name[:2])}. {title} {{#" in book
    assert "\n# Part II. The machine steering itself\n" in book


def test_every_link_inside_the_book_has_its_heading(script: ModuleType) -> None:
    book = CODE_BLOCK.sub("", script.assemble())
    pinned = set(re.findall(r"\{#([\w-]+)\}$", book, re.MULTILINE))
    titles = {script._slug(title) for _, title in HEADING.findall(book)}
    links = set(re.findall(r"\]\(#([^)]+)\)", book))
    assert links and links <= pinned | titles


def test_a_chapter_s_picture_is_in_the_book_itself(script: ModuleType) -> None:
    chapter = (script.GUIDEBOOK / "03-dynamic.md").read_text(encoding="utf-8")
    [(caption, target)] = re.findall(r"!\[([^\]]+)\]\(([^)]+)\)", chapter)
    picture = (script.GUIDEBOOK / target).resolve()
    assert picture.is_file()
    assert f"![{caption}]({picture})" in script.assemble()


@pytest.mark.parametrize("for_epub", [False, True], ids=["pdf", "epub"])
def test_the_drawing_of_the_language_stands_before_the_first_chapter(
    script: ModuleType, for_epub: bool
) -> None:
    book = script.assemble(for_epub=for_epub, paper=not for_epub)
    drawing = f"]({script.ASSETS / 'shape-of-the-language.svg'})"
    before = script.WHERE_THE_FILES_ARE if not for_epub else "## About this book {-}"
    assert book.index(before) < book.index(drawing) < book.index("First run {#first-run}")


def test_the_appendices_from_the_code_are_up_to_date() -> None:
    run = subprocess.run(
        [sys.executable, "scripts/generate-guidebook-appendices.py", "--check"],
        capture_output=True,
        text=True,
        check=False,
    )
    assert run.returncode == 0, run.stderr


def _asked(script: ModuleType, md: str) -> list[str]:
    return re.findall(r"\\roomfor\{(\d+)\}", script.room_for_blocks(md))


def test_a_short_code_block_stays_on_one_page(script: ModuleType) -> None:
    short = "```yaml\na: 1\nb: 2\n```\n"
    long = "~~~\n" + "x\n" * 60 + "```\n~~~\n"
    raw = "```{=latex}\n\\clearpage\n```\n"
    assert _asked(script, f"One.\n\n{short}\nTwo.\n{long}\n{raw}") == ["3", "9"]


def test_a_heading_is_not_left_alone_above_a_code_block(script: ModuleType) -> None:
    md = "Text.\n\n### The shape\n\n```\nx\n```\n"
    book = script.room_for_blocks(md)
    assert book.index("\\roomfor{6}") < book.index("### The shape")
    assert book.index("### The shape") < book.index("```\nx\n```")


def test_a_table_stays_on_one_page(script: ModuleType) -> None:
    table = "| a | b |\n| --- | --- |\n| 1 | 2 |\n"
    assert _asked(script, f"One.\n\n{table}\nTwo.\n\n{table}") == ["5", "5"]
    # Its last cell takes two lines of the page.
    wide = f"| a | b |\n| --- | --- |\n| 1 | {'word ' * 20} |\n"
    assert _asked(script, f"One.\n\n{wide}") == ["6"]
    # A long one can go on, on the next page.
    assert _asked(script, "| a |\n| --- |\n" + "| x |\n" * 40) == ["9"]
    assert _asked(script, f"```\n{table}```\n") == ["4"]
    book = script.room_for_blocks(f"### The shape\n\n{table}")
    assert book.index("\\roomfor{9}") < book.index("### The shape")


def test_each_chapter_of_the_pdf_says_where_it_begins_and_ends(
    script: ModuleType,
) -> None:
    """`_typeset` takes a chapter's last few lines back to the page before by these."""
    marks = re.compile(r"\\chapter(begins|ends)\{([\w-]+)\}")
    names = [Path(name).stem for name in [*script.chapters(), *script.APPENDICES]]
    expected = [(what, name) for name in names for what in ("begins", "ends")]
    assert marks.findall(script.assemble()) == expected
    assert not marks.search(script.assemble(for_epub=True))


def test_a_chapter_with_a_few_lines_on_its_last_page_is_found(
    script: ModuleType, tmp_path: Path
) -> None:
    """The heights are in XeTeX's scaled points, from the bottom of the page."""

    def line(name: str, points: int) -> str:
        return f"\\lastline{{{name}}}{{{points * 65782}}}\n"

    (tmp_path / "book.aux").write_text(
        line("02-prompt", 640) + line("grammar", 200) + line("03-dynamic", 58)
    )
    assert script._short_ends(tmp_path) == {"02-prompt"}


def test_the_edition_on_paper_says_where_its_files_are(script: ModuleType) -> None:
    assert script.WHERE_THE_FILES_ARE in script.assemble(paper=True)
    assert script.WHERE_THE_FILES_ARE not in script.assemble()


def test_asking_for_room_changes_nothing_else(script: ModuleType) -> None:
    book = script.assemble()
    asked = re.compile(r"\n```\{=latex\}\n\\roomfor\{\d+\}\n```\n\n")
    assert asked.sub("", script.room_for_blocks(book)) == book
    assert len(asked.findall(script.room_for_blocks(book))) > 100


@pytest.mark.parametrize("kept", [None, "work"], ids=["a temporary folder", "GUIDEBOOK_WORK"])
def test_a_relative_folder_is_the_one_where_the_script_was_started(
    script: ModuleType,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    kept: str | None,
) -> None:
    """pandoc runs in a folder of its own, where a relative path would lead elsewhere."""

    def pandoc(command: list[str], *, cwd: Path, stdin: str) -> str:
        for option in command:
            if option.startswith("--css="):
                assert (cwd / option.removeprefix("--css=")).is_file()
        if "-o" in command:
            target = cwd / command[command.index("-o") + 1]
            target.parent.mkdir(parents=True, exist_ok=True)  # as pandoc does
            target.write_text("the book", encoding="utf-8")
        return json.dumps({"pandoc-api-version": [1, 23], "meta": {}, "blocks": []})

    monkeypatch.setattr(script, "_run", pandoc)
    monkeypatch.setattr(shutil, "which", lambda program: program)
    if kept is None:
        monkeypatch.delenv("GUIDEBOOK_WORK", raising=False)
    else:
        monkeypatch.setenv("GUIDEBOOK_WORK", kept)
    monkeypatch.chdir(tmp_path)
    script.build(Path("out"), pdf=False, epub=True)
    assert (tmp_path / "out" / "circuitry-guidebook.epub").read_text("utf-8") == "the book"
