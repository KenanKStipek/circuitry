"""osi's documents name code that its crates have."""

import re
from functools import cache
from pathlib import Path

import pytest

ROOT = Path(__file__).parent.parent
OSI = ROOT / "oscilloscope"
ELECTRICITY = ROOT / "electricity"

# What the documents name of the standard library and of ratatui.
_FROM_OTHER_CRATES = {
    "Block::title_top",
    "CommandExt::process_group",
    "mem::forget",
    "ratatui::backend::TestBackend",
    "ratatui::style::Color",
}

# Raw strings, strings, comments and characters, so that neither a quote
# in a comment nor a slash in a string is taken for the other.
_NOT_CODE = re.compile(
    r"""r(\#*)".*?"\1|"(?:\\.|[^"\\])*"|//[^\n]*|/\*.*?\*/|'(?:\\.[^']*|[^'\\])'""", re.DOTALL
)
_ITEM = re.compile(r"\b(?:fn|struct|enum|const|static|type|mod|trait)\s+(?:mut\s+)?(\w+)")
_BODY = re.compile(r"\b(struct|enum)\s+\w+[^;{(]*\{")
_FIELD = re.compile(r"\b(\w+)\s*:(?!:)")
_VARIANT = re.compile(r"(?:^|,)\s*(\w+)")


def _body(code: str, start: int) -> tuple[str, str]:
    """The text from `start` to its closing brace: all of it, and what isn't nested."""
    depth, outer = 0, []
    for end in range(start, len(code)):
        if code[end] in "{([":
            depth += 1
        elif code[end] in "})]":
            depth -= 1
            if depth < 0:
                break
        elif depth == 0:
            outer.append(code[end])
    return code[start:end], "".join(outer)


def _defined(source: str) -> set[str]:
    """The items, fields and variants that Rust `source` defines."""
    code = _NOT_CODE.sub(" ", source)
    names = set(_ITEM.findall(code))
    for found in _BODY.finditer(code):
        whole, outer = _body(code, found.end())
        names.update(_FIELD.findall(whole))
        if found[1] == "enum":
            names.update(_VARIANT.findall(outer.replace("#", "")))
    return names


def _sources() -> list[Path]:
    return [p for root in (OSI, ELECTRICITY) for p in root.glob("crates/**/*.rs")]


@cache
def _names_of_the_crates() -> frozenset[str]:
    return frozenset().union(*(_defined(p.read_text(encoding="utf-8")) for p in _sources()))


def _in_backticks(text: str) -> list[str]:
    text = re.sub(r"^```.*?^```", "", text, flags=re.DOTALL | re.MULTILINE)
    return [re.sub(r"\s", "", span) for span in re.findall(r"`([^`]+)`", text)]


def _gone(text: str) -> list[str]:
    """The paths and Rust files in backticks in `text` that osi and electricity don't have."""
    files = {p.name for p in [*_sources(), *OSI.glob("design/*.rs")]}
    gone = set()
    for span in _in_backticks(text):
        for path in re.findall(r"\w+(?:::\w+)+", span):
            if path.split("::")[-1] not in _names_of_the_crates():
                gone.add(path)
        gone.update(name for name in re.findall(r"[\w-]+\.rs\b", span) if name not in files)
    return sorted(gone - _FROM_OTHER_CRATES)


@pytest.mark.parametrize("document", ["DESIGN.md", "README.md"])
def test_every_path_and_rust_file_in_backticks_is_in_the_crates(document: str) -> None:
    gone = _gone((OSI / document).read_text(encoding="utf-8"))
    assert not gone, f"{document} names code that is gone: {gone}"
