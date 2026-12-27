"""Reads the finished file for print, and says what a printer would send back.

    python scripts/guidebook/press.py circuitry-guidebook-print.pdf

Every page has to be 7 x 10 inches and black, with its fonts in the file, no
links, nothing see-through, and pictures of 300 dots per inch or more. Lines are
0.75 points or more, letters 7 points or more, and gray areas 10 % or more.
Nothing lies on its side, the file says nothing about itself, and the number of
pages is even.

The measures are those of Amazon's KDP, read on 2026-12-27:
https://kdp.amazon.com/en_US/help/topic/G201857950
"""

from __future__ import annotations

import math
import sys
from collections.abc import Iterator
from pathlib import Path
from typing import Any

PAGE = (504.0, 720.0)
DOTS_PER_INCH, THINNEST_LINE, SMALLEST_LETTERS = 300, 0.75, 7.0
#: The lightest gray that an area may have. PDF counts from black, 0, to white, 1.
LIGHTEST_AREA = 0.9
#: What rounding may take off a length, in points, and off a gray.
SLACK, GRAY_SLACK = 0.02, 0.004
#: How much of a picture may be lighter than that. The edges of its letters are, too.
LIGHT_PART = 0.002

Matrix = tuple[float, float, float, float, float, float]
COLORS = {b"rg", b"RG", b"k", b"K", b"sh"}
GRAY_SPACES = {"/DeviceGray", "/CalGray", "/G"}
STROKES, FILLS = {b"S", b"s", b"B", b"b", b"B*", b"b*"}, {b"f", b"F", b"f*", b"B", b"b", b"B*", b"b*"}
SHOWS_TEXT = {b"Tj", b"TJ", b"'", b'"'}
ON_ITS_SIDE = "something on its side"


def _times(m: Matrix, n: Matrix) -> Matrix:
    a, b, c, d, e, f = m
    g, h, i, j, x, y = n
    return (a * g + b * i, a * h + b * j, c * g + d * i, c * h + d * j, e * g + f * i + x, e * h + f * j + y)


def _scale(m: Matrix) -> float:
    return math.sqrt(abs(m[0] * m[3] - m[1] * m[2]))


def _is_upright(m: Matrix) -> bool:
    return m[0] > 0 and m[3] > 0 and abs(m[1]) < 0.01 * m[0]


def _is_too_light(gray: float) -> bool:
    return LIGHTEST_AREA + GRAY_SLACK < gray < 1 - GRAY_SLACK


def _light_part(picture: Any) -> float:
    """How much of the gray *picture* is an even area that is too light, from 0 to 1."""
    from PIL import Image, ImageChops

    gray = picture.convert("L")
    light = gray.point([255 * _is_too_light(value / 255) for value in range(256)])
    for right, down in ((1, 0), (0, 1)):
        same = ImageChops.difference(gray, ImageChops.offset(gray, right, down)).point([255] + [0] * 255)
        light = Image.composite(light, Image.new("L", gray.size), same)
    return light.histogram()[255] / (gray.width * gray.height)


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
    if not image.get("/ImageMask") and _light_part(image.decode_as_image()) > LIGHT_PART:
        yield f"a picture with an area of less than {1 - LIGHTEST_AREA:.0%} gray"


def _content(holder: Any, resources: Any, reader: Any, m: Matrix) -> Iterator[str]:
    """What is wrong with what *holder*, a page or a form on it, draws at *m*."""
    from pypdf.generic import ContentStream

    data = holder.get_contents() if hasattr(holder, "get_contents") else holder
    if data is None:
        return
    here, line, gray, letters = m, 1.0, 0.0, 0.0
    text: Matrix = (1, 0, 0, 1, 0, 0)
    before: list[tuple[Matrix, float, float, float]] = []
    for operands, operator in ContentStream(data, reader).operations:
        if operator == b"q":
            before.append((here, line, gray, letters))
        elif operator == b"Q" and before:
            here, line, gray, letters = before.pop()
        elif operator == b"cm":
            here = _times(tuple(map(float, operands)), here)  # type: ignore[arg-type]
        elif operator == b"w":
            line = float(operands[0])
        elif operator == b"g" or (
            # A pattern has a name there; its color space says that it is one.
            operator in (b"sc", b"scn") and len(operands) == 1 and isinstance(operands[0], (int, float))
        ):
            gray = float(operands[0])
        elif operator in STROKES | FILLS:
            if operator in STROKES and line * _scale(here) < THINNEST_LINE - SLACK:
                yield f"a line of {line * _scale(here):.2f} pt"
            if operator in FILLS and _is_too_light(gray):
                yield f"an area of {1 - gray:.0%} gray"
        elif operator == b"BT":
            text = (1, 0, 0, 1, 0, 0)
        elif operator == b"Tm":
            text = tuple(map(float, operands))  # type: ignore[assignment]
        elif operator == b"Tf":
            letters = float(operands[1])
        elif operator in SHOWS_TEXT:
            at = _times(text, here)
            if not _is_upright(at):
                yield ON_ITS_SIDE
            if letters * _scale(at) < SMALLEST_LETTERS - SLACK:
                yield f"letters of {letters * _scale(at):.2f} pt"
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
                if not _is_upright(here):
                    yield ON_ITS_SIDE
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
    about = [*(reader.trailer.get("/Info") or {}), *(["/Metadata"] if "/Metadata" in reader.trailer["/Root"] else [])]
    if about:
        found.append(f"it says something about itself: {', '.join(name[1:] for name in about)}")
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
