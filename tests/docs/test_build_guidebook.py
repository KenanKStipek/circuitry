"""scripts/build-guidebook.py puts the chapters together without changing their examples.

The book is one Markdown text before pandoc sees it, so these tests need
neither pandoc nor LaTeX.
"""

from __future__ import annotations

import importlib.util
import re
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
    names = [name for _, chapters in script.PARTS for name in chapters]
    return [script.GUIDEBOOK / name for name in [*names, *script.APPENDICES]]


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
