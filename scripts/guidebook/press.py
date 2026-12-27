"""Reads the finished file for print, and says what a printer would send back.

    python scripts/guidebook/press.py circuitry-guidebook-print.pdf

Every page has to be 7 x 10 inches and black, with its fonts in the file, no
links, nothing see-through, pictures of 300 dots per inch or more, and lines of
half a point or more. The number of pages is even.
"""

from __future__ import annotations

import math
import sys
from collections.abc import Iterator
from pathlib import Path
from typing import Any

PAGE = (504.0, 720.0)
DOTS_PER_INCH, THINNEST_LINE = 300, 0.5
#: What rounding may take off a length, in points.
SLACK = 0.02

Matrix = tuple[float, float, float, float, float, float]
COLORS = {b"rg", b"RG", b"k", b"K", b"sh"}
GRAY_SPACES = {"/DeviceGray", "/CalGray", "/G"}


def _times(m: Matrix, n: Matrix) -> Matrix:
    a, b, c, d, e, f = m
    g, h, i, j, x, y = n
    return (a * g + b * i, a * h + b * j, c * g + d * i, c * h + d * j, e * g + f * i + x, e * h + f * j + y)


def _scale(m: Matrix) -> float:
    return math.sqrt(abs(m[0] * m[3] - m[1] * m[2]))


def _is_gray(space: Any) -> bool:
    space = space.get_object() if hasattr(space, "get_object") else space
    if isinstance(space, list):
        if space[0] == "/Indexed":
            return _is_gray(space[1])
        if space[0] == "/ICCBased":
            return space[1].get_object()["/N"] == 1
        return space[0] in GRAY_SPACES
    return space in GRAY_SPACES


def _picture(image: Any, m: Matrix) -> Iterator[str]:
    if not image.get("/ImageMask") and not _is_gray(image.get("/ColorSpace")):
        yield "a picture in color"
    if "/SMask" in image:
        yield "a picture that is see-through"
    dots = min(
        image["/Width"] / (math.hypot(m[0], m[1]) / 72),
        image["/Height"] / (math.hypot(m[2], m[3]) / 72),
    )
    if dots < DOTS_PER_INCH - 1:
        yield f"a picture of {dots:.0f} dots per inch"


def _content(holder: Any, resources: Any, reader: Any, m: Matrix) -> Iterator[str]:
    """What is wrong with what *holder*, a page or a form on it, draws at *m*."""
    from pypdf.generic import ContentStream

    data = holder.get_contents() if hasattr(holder, "get_contents") else holder
    if data is None:
        return
    here, line = m, 1.0
    before: list[tuple[Matrix, float]] = []
    for operands, operator in ContentStream(data, reader).operations:
        if operator == b"q":
            before.append((here, line))
        elif operator == b"Q" and before:
            here, line = before.pop()
        elif operator == b"cm":
            here = _times(tuple(map(float, operands)), here)  # type: ignore[arg-type]
        elif operator == b"w":
            line = float(operands[0])
        elif operator in (b"S", b"s", b"B", b"b", b"B*", b"b*") and line * _scale(here) < THINNEST_LINE - SLACK:
            yield f"a line of {line * _scale(here):.2f} pt"
        elif operator == b"re":
            sides = abs(float(operands[2])) * _scale(here), abs(float(operands[3])) * _scale(here)
            if 0 < min(sides) < THINNEST_LINE - SLACK:
                yield f"a line of {min(sides):.2f} pt"
        elif operator in COLORS:
            yield f"color ({operator.decode()})"
        elif operator in (b"cs", b"CS") and operands[0] not in GRAY_SPACES:
            space = resources.get("/ColorSpace", {}).get(operands[0])
            if space is None or not _is_gray(space):
                yield f"color ({operands[0]})"
        elif operator == b"INLINE IMAGE":
            yield "a picture inside the page's own text, which can't be checked"
        elif operator == b"Do":
            form = resources["/XObject"][operands[0]].get_object()
            if form["/Subtype"] == "/Image":
                yield from _picture(form, here)
                continue
            inner = _times(tuple(map(float, form.get("/Matrix", (1, 0, 0, 1, 0, 0)))), here)  # type: ignore[arg-type]
            its = form.get("/Resources", resources).get_object()
            yield from _resources(form, its)
            yield from _content(form, its, reader, inner)


def _resources(holder: Any, resources: Any) -> Iterator[str]:
    if holder.get("/Group", {}).get("/S") == "/Transparency":
        yield "a group for see-through parts"
    for state in (value.get_object() for value in resources.get("/ExtGState", {}).values()):
        mask, blend = state.get("/SMask", "/None"), state.get("/BM", "/Normal")
        if float(state.get("/ca", 1)) < 1 or float(state.get("/CA", 1)) < 1 or mask != "/None" or blend not in ("/Normal", "/Compatible"):
            yield "something see-through"
    for font in (value.get_object() for value in resources.get("/Font", {}).values()):
        if font["/Subtype"] == "/Type3":
            continue  # its letters are drawings in the file
        described = font["/DescendantFonts"][0].get_object() if "/DescendantFonts" in font else font
        files = described.get("/FontDescriptor", {}).keys() & {"/FontFile", "/FontFile2", "/FontFile3"}
        if not files:
            yield f"the font {font.get('/BaseFont')} isn't in the file"


def problems(path: Path) -> list[str]:
    """What is wrong with the file for print at *path*, page by page."""
    from pypdf import PdfReader

    reader = PdfReader(path)
    found: list[str] = []
    if len(reader.pages) % 2:
        found.append(f"{len(reader.pages)} pages, an odd number")
    if reader.trailer["/Root"].get("/Outlines") is not None:
        found.append("it has bookmarks")
    for number, page in enumerate(reader.pages, 1):
        here: dict[str, None] = {}
        for box in (page.mediabox, page.cropbox, page.trimbox):
            if any(abs(have - want) > 0.1 for have, want in zip((box.width, box.height), PAGE, strict=True)):
                here[f"{box.width / 72:.2f} x {box.height / 72:.2f} inches"] = None
        if page.rotation:
            here["it is turned"] = None
        if page.get("/Annots"):
            here["links or annotations"] = None
        resources = page.get("/Resources", {}).get_object()
        here |= dict.fromkeys(_resources(page, resources))
        here |= dict.fromkeys(_content(page, resources, reader, (1, 0, 0, 1, 0, 0)))
        found += [f"page {number}: {what}" for what in here]
    return found


def main(arguments: list[str] | None = None) -> None:
    [path] = arguments if arguments is not None else sys.argv[1:]
    found = problems(Path(path))
    if found:
        sys.exit("\n".join([f"{path} isn't ready for print:", *found]))
    print(f"{path} is ready for print")


if __name__ == "__main__":
    main()
