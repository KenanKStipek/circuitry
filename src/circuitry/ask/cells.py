"""Texts in the cells of a terminal: how wide they are, and where they are cut.

What a person sees as one character is one *cluster*, whatever it is made of: a
letter with its accents, an emoji with its skin tone, a flag. electricity has a port
in ``electricity-ask/src/cells.rs``.
"""

from __future__ import annotations

from bisect import bisect_right
from collections.abc import Iterable

from .cell_table import NONE, TWO
from .form import one_line

_JOINER = "‍"
_AS_EMOJI = "️"


def _is_in(table: tuple[tuple[int, int], ...], char: str) -> bool:
    code = ord(char)
    at = bisect_right(table, (code, 0x110000)) - 1
    return at >= 0 and code <= table[at][1]


def _is_flag_half(char: str) -> bool:
    return "\U0001f1e6" <= char <= "\U0001f1ff"


def _goes_on(cluster: str, char: str) -> bool:
    """Whether *char* belongs to the *cluster* before it."""
    if cluster in "\n\t" or char in "\n\t":
        return False
    if len(cluster) == 1 and _is_flag_half(cluster) and _is_flag_half(char):
        return True
    is_tone = "\U0001f3fb" <= char <= "\U0001f3ff"
    return cluster[-1] == _JOINER or is_tone or _is_in(NONE, char)


def clusters(text: str) -> list[str]:
    if text.isascii():
        return list(text)
    found: list[str] = []
    for char in text:
        if found and _goes_on(found[-1], char):
            found[-1] += char
        else:
            found.append(char)
    return found


def _cells_of(cluster: str) -> int:
    if cluster.isascii():
        return 1
    first = cluster[0]
    if _is_in(TWO, first) or _AS_EMOJI in cluster or _is_flag_half(first):
        return 2
    return 0 if len(cluster) == 1 and _is_in(NONE, first) else 1


def width(text: str) -> int:
    return len(text) if text.isascii() else sum(_cells_of(cluster) for cluster in clusters(text))


def cut(text: str, most: int) -> str:
    """The beginning of *text* in at most *most* cells, with … if that isn't all."""
    if width(text) <= most:
        return text
    return first_in(text, most - 1) + "…" if most > 0 else ""


def cut_before(text: str, most: int) -> str:
    """The end of *text*, as :func:`cut`."""
    if width(text) <= most:
        return text
    return "…" + last_in(text, most - 1) if most > 0 else ""


def first_in(text: str, most: int) -> str:
    """As much of the beginning of *text* as there is room for."""
    return "".join(_fitting(clusters(text), most))


def last_in(text: str, most: int) -> str:
    return "".join(reversed(_fitting(reversed(clusters(text)), most)))


def _fitting(parts: Iterable[str], most: int) -> list[str]:
    kept, used = [], 0
    for cluster in parts:
        used += _cells_of(cluster)
        if used > most:
            break
        kept.append(cluster)
    return kept


def rows(text: str, most: int) -> list[tuple[int, int]]:
    """Where each line of *text* begins and ends, in characters, if none is wider than
    *most*. A space at the end of one may stand out."""
    found: list[tuple[int, int]] = []
    start = 0
    for paragraph in text.split("\n"):
        at, used = start, 0
        #: Behind the last space of this line, and what is used up to there.
        space: tuple[int, int] | None = None
        for cluster in clusters(paragraph):
            cells = _cells_of(cluster)
            if cluster == " ":
                at, used = at + 1, used + 1
                space = at, used
                continue
            if used + cells > most and at > start:
                end, before = space if space is not None else (at, used)
                found.append((start, end))
                start, used, space = end, used - before, None
            at, used = at + len(cluster), used + cells
        found.append((start, at))
        start = at + 1
    return found


def wrapped(text: str, most: int) -> list[str]:
    text = text.replace("\t", "    ")
    return [one_line_as_it_is(text[start:end]).rstrip(" ") for start, end in rows(text, most)]


def one_line_as_it_is(text: str) -> str:
    """:func:`~circuitry.ask.form.one_line`, with the spaces around it."""
    return one_line(f"|{text}|")[1:-1]
