"""The check of the guidebook's file for print finds what a printer would send back."""

from __future__ import annotations

import importlib
import sys
from pathlib import Path
from typing import Any

import pytest

pypdf = pytest.importorskip("pypdf")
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


def _image(space: str, **more: Any) -> DecodedStreamObject:
    """A picture of 600 by 300 dots."""
    size = {"Width": NumberObject(600), "Height": NumberObject(300), "BitsPerComponent": NumberObject(8)}
    return _stream(b"\0", Subtype=NameObject("/Image"), ColorSpace=NameObject(space), **size, **more)


def _pdf(path: Path, drawing: bytes = b"", *, count: int = 2, size: tuple[float, float] = press.PAGE, **resources: Any) -> Path:
    writer = pypdf.PdfWriter()
    for _ in range(count):
        page = writer.add_blank_page(*size)
    page[NameObject("/Contents")] = writer._add_object(_stream(drawing))
    page[NameObject("/Resources")] = _dictionary(
        **{kind: _dictionary(X=writer._add_object(what)) for kind, what in resources.items()}
    )
    writer.write(path)
    return path


def test_a_file_that_is_ready(tmp_path: Path) -> None:
    drawing = b"0.5 g 0 0 10 10 re f 0.5 w 0 0 m 9 9 l S q 144 0 0 72 0 0 cm /X Do Q"
    assert press.problems(_pdf(tmp_path / "a.pdf", drawing, XObject=_image("/DeviceGray"))) == []


@pytest.mark.parametrize(
    ("drawing", "problem"),
    [
        (b"1 0 0 rg", "color (rg)"),
        (b"0 0 0 RG", "color (RG)"),
        (b"0 0 0 1 k", "color (k)"),
        (b"/DeviceRGB cs", "color (/DeviceRGB)"),
        (b"0.3 w 0 0 m 9 9 l S", "a line of 0.30 pt"),
        (b"0.5 0 0 0.5 0 0 cm 0.8 w 0 0 m 9 9 l S", "a line of 0.40 pt"),
        (b"0 0 100 0.2 re f", "a line of 0.20 pt"),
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
        (_image("/DeviceGray", SMask=NumberObject(0)), 144, "a picture that is see-through"),
    ],
    ids=["color", "dots", "see-through"],
)
def test_pictures(tmp_path: Path, image: Any, wide: int, problem: str) -> None:
    drawing = f"{wide} 0 0 {wide / 2} 0 0 cm /X Do".encode()
    assert press.problems(_pdf(tmp_path / "a.pdf", drawing, XObject=image)) == [f"page 2: {problem}"]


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
