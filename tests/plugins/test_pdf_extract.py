"""``pdf_extract`` with ``pdfplumber`` itself, on small PDFs that are written here."""

from __future__ import annotations

import logging
from pathlib import Path
from typing import Any

import pytest

from circuitry.plugins.pdf_extract import PdfExtractPlugin, _gap_between_words

pytest.importorskip("pdfplumber")

LINES = [
    "same answer to the same question, others choose new words",
    "each time, and a prompt that worked once has only worked once.",
]


def _pdf(file: Path, content: str) -> str:
    """One page with *content*, the operators of PDF for what stands on it."""
    stream = content.encode("latin-1")
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
        (
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R"
            b" /Resources << /Font << /F1 5 0 R >> >> >>"
        ),
        b"<< /Length %d >>\nstream\n%s\nendstream" % (len(stream), stream),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    ]
    data, places = b"%PDF-1.4\n", []
    for number, each in enumerate(objects, 1):
        places.append(len(data))
        data += b"%d 0 obj\n%s\nendobj\n" % (number, each)
    start = len(data)
    data += b"xref\n0 6\n0000000000 65535 f \n" + b"".join(b"%010d 00000 n \n" % at for at in places)
    data += b"trailer << /Size 6 /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % start
    file.write_bytes(data)
    return str(file)


def _by_gaps(line: str, *, gap: int, size: int) -> str:
    """*line* with gaps of *gap* thousandths of the size of the letters in place of its spaces."""
    words = f" {-gap} ".join(f"({word})" for word in line.split())
    return f"/F1 {size} Tf [{words}] TJ"


def _page(lines: list[str]) -> str:
    return "BT 72 720 Td 14 TL " + " T* ".join(lines) + " ET"


def _value(file: str, **params: Any) -> Any:
    return PdfExtractPlugin().execute(params={"path": file, **params}).value


@pytest.mark.parametrize("size", [6, 10, 24])
@pytest.mark.parametrize("gap", [200, 280, 500])
def test_gaps_between_words_are_spaces(tmp_path: Path, size: int, gap: int) -> None:
    """#1202: at 10 points and a gap of a fifth of that, all words of a line were one."""
    file = _pdf(tmp_path / "a.pdf", _page([_by_gaps(line, gap=gap, size=size) for line in LINES]))

    assert _value(file) == "\n".join(LINES)
    assert _value(file, mode="per_page") == ["\n".join(LINES)]


def test_letters_that_stand_close_are_one_word(tmp_path: Path) -> None:
    kerned = "/F1 10 Tf [(T) 80 (ype) -280 (A) 70 (V) -60 (A) -280 (w) -100 (ide)] TJ"
    assert _value(_pdf(tmp_path / "a.pdf", _page([kerned]))) == "Type AVA wide"


def test_a_page_with_spaces_is_read_as_before(tmp_path: Path) -> None:
    """Its letters may stand wide apart: where the spaces are characters, no gap is one."""
    wide = "/F1 10 Tf 2.2 Tc (spaced out words in a line of their own) Tj"
    assert _value(_pdf(tmp_path / "a.pdf", _page([wide]))) == "spaced out words in a line of their own"


def test_the_cells_of_a_table(tmp_path: Path) -> None:
    boxes = "72 690 200 30 re S 272 690 200 30 re S 72 660 200 30 re S 272 660 200 30 re S "
    cells = [("What it costs", 80, 700), ("Per month or year", 280, 700), ("One big thing", 80, 670), ("12 or 99", 280, 670)]
    texts = "".join(f"BT {x} {y} Td {_by_gaps(text, gap=230, size=9)} ET " for text, x, y in cells)
    file = _pdf(tmp_path / "a.pdf", boxes + texts)

    assert _value(file, mode="tables") == [
        [[["What it costs", "Per month or year"], ["One big thing", "12 or 99"]]]
    ]


def test_a_script_without_spaces_gets_none() -> None:
    class Page:
        def __init__(self, text: str) -> None:
            self.chars = [{"text": char} for char in text]

    assert _gap_between_words(Page("\u6708\u76f8\u949f\u663e\u793a\u4e0b\u4e00\u6b21")) == {}
    assert _gap_between_words(Page("")) == {}
    assert _gap_between_words(Page("Itcorrectswhatyoulookat")) != {}


def test_the_warnings_of_the_library_stay_off_the_terminal(capfd: pytest.CaptureFixture[str]) -> None:
    root = logging.getLogger()
    before, root.handlers = root.handlers, []
    try:
        logging.getLogger("pdfminer.pdffont").warning("Could not get FontBBox")
    finally:
        root.handlers = before
    assert capfd.readouterr().err == ""
