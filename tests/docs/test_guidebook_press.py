"""The check of the guidebook's file for print finds what a printer would send back."""

from __future__ import annotations

import importlib
import sys
from pathlib import Path
from typing import Any

import pytest

pypdf = pytest.importorskip("pypdf")
pytest.importorskip("PIL")
from pypdf.generic import (  # noqa: E402
    ArrayObject,
    DecodedStreamObject,
    DictionaryObject,
    FloatObject,
    NameObject,
    NumberObject,
)

sys.path.insert(0, str(Path("scripts").resolve()))
press = importlib.import_module("guidebook.press")
pictures = importlib.import_module("guidebook.pictures")


def _dictionary(**entries: Any) -> DictionaryObject:
    return DictionaryObject({NameObject(f"/{key}"): value for key, value in entries.items()})


def _stream(data: bytes, **entries: Any) -> DecodedStreamObject:
    stream = DecodedStreamObject()
    stream.update(_dictionary(**entries))
    stream.set_data(data)
    return stream


def _image(space: str, light: int = 0, **more: Any) -> DecodedStreamObject:
    """A picture of 600 by 300 dots, white with a black line, or with an area of the gray *light* below it."""
    size = {"Width": NumberObject(600), "Height": NumberObject(300), "BitsPerComponent": NumberObject(8)}
    dots = b"\xff" * 600 * 100 + b"\0" * 600 * 100 + bytes([light]) * 600 * 100
    return _stream(dots * (3 if space == "/DeviceRGB" else 1), Subtype=NameObject("/Image"), ColorSpace=NameObject(space), **size, **more)


def _pdf(path: Path, drawing: bytes = b"", *, count: int = 2, size: tuple[float, float] = press.PAGE, **resources: Any) -> Path:
    writer = pypdf.PdfWriter()
    for _ in range(count):
        page = writer.add_blank_page(*size)
    page[NameObject("/Contents")] = writer._add_object(_stream(drawing))
    page[NameObject("/Resources")] = _dictionary(
        **{kind: _dictionary(X=writer._add_object(what)) for kind, what in resources.items()}
    )
    writer.metadata = None
    writer.write(path)
    return path


def test_a_file_that_is_ready(tmp_path: Path) -> None:
    drawing = b"0.9 g 0 0 10 10 re f 1 g 0 0 10 10 re f 0.75 w 0 0 m 9 9 l S q 144 0 0 72 0 0 cm /X Do Q"
    assert press.problems(_pdf(tmp_path / "a.pdf", drawing, XObject=_image("/DeviceGray"))) == []


@pytest.mark.parametrize(
    ("drawing", "problem"),
    [
        (b"1 0 0 rg", "color (rg)"),
        (b"0 0 0 RG", "color (RG)"),
        (b"0 0 0 1 k", "color (k)"),
        (b"/DeviceRGB cs", "color (/DeviceRGB)"),
        (b"/Pattern cs /P0 scn 0 0 9 9 re f", "color (/Pattern)"),
        (b"0.7 w 0 0 m 9 9 l S", "a line of 0.70 pt"),
        (b"0.5 0 0 0.5 0 0 cm 0.8 w 0 0 m 9 9 l S", "a line of 0.40 pt"),
        (b"0 0 100 0.6 re f", "a line of 0.60 pt"),
        (b"0.95 g 0 0 9 9 re f", "an area of 5% gray"),
        (b"/DeviceGray cs 0.93 sc 0 0 9 9 re B", "an area of 7% gray"),
        (b"q 0.5 g Q 0.95 g q 0 g Q 0 0 9 9 re f", "an area of 5% gray"),
        (b"BT /F 6 Tf (a) Tj ET", "letters of 6.00 pt"),
        (b"0.5 0 0 0.5 0 0 cm BT /F 10 Tf 1.2 0 0 1.2 9 9 Tm [(a)] TJ ET", "letters of 6.00 pt"),
        (b"BT /F 9 Tf 0 1 -1 0 9 9 Tm (a) Tj ET", "something on its side"),
        (b"0 1 -1 0 0 0 cm BT /F 9 Tf (a) Tj ET", "something on its side"),
    ],
)
def test_what_a_page_draws(tmp_path: Path, drawing: bytes, problem: str) -> None:
    assert press.problems(_pdf(tmp_path / "a.pdf", drawing)) == [f"page 2: {problem}"]


def test_what_a_form_on_the_page_draws_is_looked_at_too(tmp_path: Path) -> None:
    form = _stream(b"1 0 0 rg", Subtype=NameObject("/Form"))
    assert press.problems(_pdf(tmp_path / "a.pdf", b"/X Do", XObject=form)) == ["page 2: color (rg)"]


@pytest.mark.parametrize(
    ("image", "wide", "problem"),
    [
        (_image("/DeviceRGB"), 144, "a picture in color"),
        (_image("/DeviceGray"), 288, "a picture of 150 dots per inch"),
        (_image("/DeviceGray", light=245), 144, "a picture with an area of less than 10% gray"),
    ],
    ids=["color", "dots", "too light"],
)
def test_pictures(tmp_path: Path, image: Any, wide: int, problem: str) -> None:
    drawing = f"{wide} 0 0 {wide / 2} 0 0 cm /X Do".encode()
    assert press.problems(_pdf(tmp_path / "a.pdf", drawing, XObject=image)) == [f"page 2: {problem}"]


def test_a_see_through_picture(tmp_path: Path) -> None:
    writer = pypdf.PdfWriter(clone_from=_pdf(tmp_path / "a.pdf", b"144 0 0 72 0 0 cm /X Do", XObject=_image("/DeviceGray")))
    mask = writer._add_object(_image("/DeviceGray"))
    writer.pages[1]["/Resources"]["/XObject"]["/X"][NameObject("/SMask")] = mask
    writer.metadata = None
    writer.write(tmp_path / "b.pdf")
    assert press.problems(tmp_path / "b.pdf") == ["page 2: a picture that is see-through"]


def test_a_picture_on_its_side(tmp_path: Path) -> None:
    path = _pdf(tmp_path / "a.pdf", b"0 144 -72 0 0 0 cm /X Do", XObject=_image("/DeviceGray"))
    assert press.problems(path) == ["page 2: something on its side"]


def test_letters_of_seven_points_and_text_that_is_upright_again(tmp_path: Path) -> None:
    drawing = b"1 0 0 -1 0 720 cm BT /F 7 Tf 1 0 0 -1 9 9 Tm (a) Tj ET"
    assert press.problems(_pdf(tmp_path / "a.pdf", drawing)) == []


def test_a_turned_page(tmp_path: Path) -> None:
    writer = pypdf.PdfWriter(clone_from=_pdf(tmp_path / "a.pdf"))
    writer.pages[0][NameObject("/Rotate")] = NumberObject(90)
    writer.metadata = None
    writer.write(tmp_path / "b.pdf")
    assert press.problems(tmp_path / "b.pdf") == ["page 1: it is turned"]


def test_what_a_file_says_about_itself(tmp_path: Path) -> None:
    writer = pypdf.PdfWriter(clone_from=_pdf(tmp_path / "a.pdf"))
    writer.metadata = {"/Title": "The Circuitry Guidebook", "/Producer": "XeTeX"}
    writer._root_object[NameObject("/Metadata")] = writer._add_object(_stream(b"<x/>"))
    writer.pdf_header = "%PDF-1.7"
    writer.write(tmp_path / "b.pdf")
    assert press.problems(tmp_path / "b.pdf") == ["it says something about itself: Title, Producer, Metadata"]
    pictures.without_metadata(tmp_path / "b.pdf", tmp_path / "c.pdf")
    assert press.problems(tmp_path / "c.pdf") == []
    assert pypdf.PdfReader(tmp_path / "c.pdf").pdf_header == "%PDF-1.7"


def test_a_photo_in_gray_has_white_and_no_area_that_is_almost_white(tmp_path: Path) -> None:
    from PIL import Image

    shades = Image.new("L", (256, 1))
    shades.putdata(range(256))
    shades.save(tmp_path / "a.png")
    pictures.photo_to_gray(tmp_path / "a.png", tmp_path / "b.png")
    with Image.open(tmp_path / "b.png") as gray:
        values = list(gray.tobytes())
    assert values == sorted(values) and {0, 229, 255} <= set(values)
    assert not set(range(230, 255)) & set(values)


def test_something_see_through(tmp_path: Path) -> None:
    half = _dictionary(ca=FloatObject(0.5))
    assert press.problems(_pdf(tmp_path / "a.pdf", ExtGState=half)) == ["page 2: something see-through"]


def test_a_font_that_is_not_in_the_file(tmp_path: Path) -> None:
    font = _dictionary(Subtype=NameObject("/Type1"), BaseFont=NameObject("/Helvetica"))
    assert press.problems(_pdf(tmp_path / "a.pdf", Font=font)) == ["page 2: the font /Helvetica isn't in the file"]


def test_the_size_and_the_number_of_the_pages(tmp_path: Path) -> None:
    letter = _pdf(tmp_path / "a.pdf", count=1, size=(612, 792))
    assert press.problems(letter) == ["1 pages, an odd number", "page 1: 8.50 x 11.00 inches"]


def test_links_and_bookmarks(tmp_path: Path) -> None:
    writer = pypdf.PdfWriter(clone_from=_pdf(tmp_path / "a.pdf"))
    writer.add_outline_item(title="One", page_number=0)
    writer.pages[0][NameObject("/Annots")] = ArrayObject([_dictionary(Subtype=NameObject("/Link"))])
    writer.metadata = None
    writer.write(tmp_path / "b.pdf")
    assert press.problems(tmp_path / "b.pdf") == ["it has bookmarks", "page 1: links or annotations"]


def test_a_file_that_is_not_ready_ends_the_check_with_an_error(tmp_path: Path) -> None:
    with pytest.raises(SystemExit, match="isn't ready for print"):
        press.main([str(_pdf(tmp_path / "a.pdf", b"1 0 0 rg"))])


def test_a_picture_becomes_gray(tmp_path: Path) -> None:
    form = _stream(b"0 1 0 RG", Subtype=NameObject("/Form"))
    path = _pdf(tmp_path / "a.pdf", b"1 1 1 rg /X Do", XObject=form)
    assert press.problems(path) == ["page 2: color (rg)", "page 2: color (RG)"]
    pictures.to_gray(path)
    assert press.problems(path) == []
    assert b"0.587 G" in pypdf.PdfReader(path).pages[1]["/Resources"]["/XObject"]["/X"].get_data()
