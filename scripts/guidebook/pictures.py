"""The guidebook's pictures as files that XeTeX takes: SVG becomes PDF, and for print everything becomes gray.

A printer who works in black wants gray to be said as gray, not as three equal
parts of red, green and blue. `rsvg-convert` always says the latter, so `to_gray`
writes each color of a PDF anew.
"""

from __future__ import annotations

import colorsys
import re
import subprocess
from pathlib import Path

HEX = re.compile(r"#([0-9a-fA-F]{6})\b")


#: What the shape's own legend says on black, and what it has to say on white, and in gray.
ON_WHITE = {"bright = the two base monads": "thick = the two base monads"}
IN_GRAY = {"green ⟳ holds effects again · purple = composition · coral = the runtime loop · ": "⟳ goes round again · "}


def for_paper(svg: str, *, gray: bool) -> str:
    """The *svg* of the language's shape, which is drawn on black, on white, with its light and dark changed
    round. It stands sideways on a page of its own, so its smallest letters and lines have to be larger.
    With *gray* its legend doesn't speak of colors."""

    def turn(match: re.Match[str]) -> str:
        red, green, blue = (int(match[1][i : i + 2], 16) / 255 for i in (0, 2, 4))
        hue, light, strong = colorsys.rgb_to_hls(red, green, blue)
        light = 1 - light if light < 0.35 else 0.05 + (1 - light) * 0.75
        return "#" + "".join(f"{round(part * 255):02x}" for part in colorsys.hls_to_rgb(hue, min(1.0, light), strong))

    for said, instead in (ON_WHITE | (IN_GRAY if gray else {})).items():
        if said not in svg:
            raise ValueError(f"the shape's legend doesn't say any more: {said}")
        svg = svg.replace(said, instead)
    ground = re.compile(r'<rect x="-20" y="-66"[^>]*/>\n?')
    svg = HEX.sub(turn, ground.sub("", svg, count=1))
    return svg.replace('font-size="13"', 'font-size="16"').replace('stroke-width="1"', 'stroke-width="1.5"')


def to_pdf(svg: Path, pdf: Path) -> None:
    subprocess.run(["rsvg-convert", "--format", "pdf", "--output", str(pdf), str(svg)], check=True)


def _luminance(red: float, green: float, blue: float) -> float:
    return 0.299 * red + 0.587 * green + 0.114 * blue


def to_gray(pdf: Path) -> None:
    """Writes the picture *pdf* anew with each of its colors as a gray."""
    from pypdf import PdfReader, PdfWriter
    from pypdf.generic import ContentStream, FloatObject, NameObject

    writer = PdfWriter(clone_from=PdfReader(pdf))

    def gray(drawing: ContentStream) -> bytes:
        operations = []
        for operands, operator in drawing.operations:
            if operator in (b"rg", b"RG"):
                value = _luminance(*(float(part) for part in operands))
                operations.append(([FloatObject(round(value, 3))], b"g" if operator == b"rg" else b"G"))
            else:
                operations.append((operands, operator))
        drawing.operations = operations
        return drawing.get_data()

    # A group has colors of its own, for see-through parts that these pictures don't have.
    for page in writer.pages:
        drawing = ContentStream(page.get_contents(), writer)
        drawing.set_data(gray(drawing))
        page[NameObject("/Contents")] = writer._add_object(drawing)
        page.pop("/Group", None)
    for number in range(1, len(writer._objects) + 1):
        form = writer.get_object(number)
        if isinstance(form, dict) and form.get("/Subtype") == "/Form":
            form.set_data(gray(ContentStream(form, writer)))
            form.pop("/Group", None)
    writer.write(pdf)


def photo_to_gray(source: Path, target: Path) -> None:
    """The picture *source* in gray, with its light ground as white and its text as dark as it can be."""
    from PIL import Image

    with Image.open(source) as image:
        gray = image.convert("L")
    dark, light = 45, 232
    gray.point(lambda value: max(0, min(255, round((value - dark) * 255 / (light - dark))))).save(target)
