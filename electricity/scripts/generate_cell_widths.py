#!/usr/bin/env python3
"""``src/circuitry/ask/cell_table.py`` and ``electricity-ask/src/cell_table.rs``:
the characters that take no cell of a terminal, and those that take two. The
tables are of Unicode 14, that of CPython 3.11, so a form is drawn the same
whichever Python runs it, and in both engines.

Usage: python electricity/scripts/generate_cell_widths.py [--check]
"""

from __future__ import annotations

import argparse
import sys
import unicodedata
from collections.abc import Callable
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PYTHON = ROOT / "src/circuitry/ask/cell_table.py"
RUST = ROOT / "electricity/crates/electricity-ask/src/cell_table.rs"

#: Format characters that are drawn.
SHOWN = {0xAD, *range(0x600, 0x606), 0x6DD, 0x70F, 0x890, 0x891, 0x8E2, 0x110BD, 0x110CD}


def takes_none(char: str) -> bool:
    if 0x1160 <= ord(char) <= 0x11FF:
        return True  # The middle and the end of a Hangul syllable.
    return unicodedata.category(char) in ("Mn", "Me", "Cf") and ord(char) not in SHOWN


def takes_two(char: str) -> bool:
    return unicodedata.east_asian_width(char) in "WF" and not takes_none(char)


def ranges(fits: Callable[[str], bool]) -> list[tuple[int, int]]:
    """First and last. A gap in which nothing is assigned counts as what is around it."""
    found: list[tuple[int, int]] = []
    is_open = False
    for code in range(0xA0, 0x110000):
        char = chr(code)
        if fits(char):
            if is_open:
                found[-1] = (found[-1][0], code)
            else:
                found.append((code, code))
            is_open = True
        elif unicodedata.category(char) != "Cn":
            is_open = False
    return found


def _rows(pairs: list[tuple[int, int]]) -> str:
    each = [f"(0x{first:x}, 0x{last:x})," for first, last in pairs]
    return "".join(f"    {' '.join(each[at:at + 5])}\n" for at in range(0, len(each), 5))


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="say if a file is stale, and write nothing")
    check = parser.parse_args().check
    assert unicodedata.unidata_version == "14.0.0", "run this with Python 3.11"
    none, two = _rows(ranges(takes_none)), _rows(ranges(takes_two))
    by = "electricity/scripts/generate_cell_widths.py"
    python = (
        f'"""Written by {by}."""\n\n'
        f"NONE: tuple[tuple[int, int], ...] = (\n{none})\nTWO: tuple[tuple[int, int], ...] = (\n{two})\n"
    )
    rust = (
        f"//! Written by {by}.\n\n"
        f"#[rustfmt::skip]\npub(crate) const NONE: &[(u32, u32)] = &[\n{none}];\n\n"
        f"#[rustfmt::skip]\npub(crate) const TWO: &[(u32, u32)] = &[\n{two}];\n"
    )
    stale = 0
    for file, made in ((PYTHON, python), (RUST, rust)):
        if not check:
            file.write_text(made, encoding="utf-8")
        elif not file.exists() or file.read_text(encoding="utf-8") != made:
            print(f"stale: {file.relative_to(ROOT)}", file=sys.stderr)
            stale = 1
    return stale


if __name__ == "__main__":
    raise SystemExit(main())
