"""The tests in parts, for CI: each part runs on a machine of its own, and together they are all tests."""

from __future__ import annotations

import zlib
from collections.abc import Callable, Iterable
from typing import TypeVar

_T = TypeVar("_T")


def part_of(text: str) -> tuple[int, int]:
    """"2/3", the second of three, as its two numbers."""
    number, _, of = text.partition("/")
    if number.isdecimal() and of.isdecimal() and 1 <= int(number) <= int(of):
        return int(number), int(of)
    raise ValueError(f"--part {text}: write 2/3 for the second of three parts")


def divided(tests: Iterable[_T], text: str, name: Callable[[_T], str]) -> tuple[list[_T], list[_T]]:
    """Those of *tests* that are in the part *text*, and the others. The name of a test
    decides, so the workers of `pytest -n` all come to the same."""
    number, of = part_of(text)
    mine: list[_T] = []
    others: list[_T] = []
    for test in tests:
        (mine if zlib.crc32(name(test).encode()) % of == number - 1 else others).append(test)
    return mine, others
