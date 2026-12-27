"""The guidebook's pictures as files that XeTeX takes: SVG becomes PDF, and for print everything becomes gray.

A printer who works in black wants gray to be said as gray, not as three equal
parts of red, green and blue. `rsvg-convert` always says the latter, so `to_gray`
writes each color of a PDF anew.
"""

from __future__ import annotations

import re
import subprocess
from pathlib import Path

#: The finest line and the lightest gray area that a printer takes (`press.py`), as the figures say them:
#: a pixel is 0.75 points.
FINEST_LINE, LIGHTEST_GRAY = 1.0, 229
WHITE = 255

STROKE_WIDTH = re.compile(r'stroke-width="([\d.]+)"')
FILL = re.compile(r'fill="#([0-9a-fA-F]{6}|[0-9a-fA-F]{3})"')


def for_paper(svg: str) -> str:
    """The figure *svg* with its finest lines and its lightest areas as a printer needs them. White stays white."""

    def area(match: re.Match[str]) -> str:
        digits = match[1] if len(match[1]) == 6 else "".join(2 * digit for digit in match[1])
        light = _luminance(*(int(digits[i : i + 2], 16) for i in (0, 2, 4)))
        return f'fill="#{LIGHTEST_GRAY:02x}{LIGHTEST_GRAY:02x}{LIGHTEST_GRAY:02x}"' if LIGHTEST_GRAY < light < WHITE - 0.5 else match[0]

    svg = STROKE_WIDTH.sub(lambda match: f'stroke-width="{max(FINEST_LINE, float(match[1])):g}"', svg)
    return FILL.sub(area, svg)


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


def without_metadata(source: Path, target: Path) -> None:
    """The PDF *source* without what it says about itself: title, author, programs and dates."""
    from pypdf import PdfReader, PdfWriter

    reader = PdfReader(source)
    writer = PdfWriter(clone_from=reader)
    writer.pdf_header = reader.pdf_header
    writer.metadata = None
    writer.xmp_metadata = None
    writer.write(target)


def photo_to_gray(source: Path, target: Path) -> None:
    """The picture *source* in gray, with its light ground as white, its text as dark as it can be, and
    no area between white and the lightest gray that a printer takes."""
    from PIL import Image

    with Image.open(source) as image:
        gray = image.convert("L")
    # The Studio's light theme: its ground is 239, and the lightest thing on it, a block of code, 229.
    dark, light, ground = 45, 232, 236

    def tone(value: int) -> int:
        if value >= ground:
            return WHITE
        return max(0, min(LIGHTEST_GRAY, round((value - dark) * WHITE / (light - dark))))

    gray.point([tone(value) for value in range(256)]).save(target)
