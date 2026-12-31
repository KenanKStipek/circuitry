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
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>",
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


#: On a page without spaces a line with some is an exception: these lines have none, and are most of it.
PLAIN = " ".join(_by_gaps(line, gap=250, size=7) + " T*" for line in LINES)
SPACED = [0, 0.05, 0.1, 0.15, 0.2, 0.25, 0.3]


def _letter_spaced(text: str, *, size: int, spacing: float, gap: int | None) -> str:
    """*text* with *spacing*, a share of *size*, after each letter. Its spaces are characters, or
    gaps of *gap* thousandths."""
    shown = f"({text}) Tj" if gap is None else _by_gaps(text, gap=gap, size=size)
    return f"BT /F1 {size} Tf {spacing * size:.3f} Tc 20 600 Td {shown} ET"


@pytest.mark.parametrize("gap", [None, 220, 300], ids=["real spaces", "gaps", "wide gaps"])
@pytest.mark.parametrize("size", [8, 12, 36])
@pytest.mark.parametrize("spacing", SPACED)
@pytest.mark.parametrize("text", ["Tracked Title", "Gr\u00f6\u00dfe und Ma\u00df", "CONTENTS", "Room 12 in 2026"])
def test_a_letter_spaced_line(tmp_path: Path, text: str, spacing: float, size: int, gap: int | None) -> None:
    """#1266: from a spacing of 0.2 on, it was `T r a c k e d T i t l e`, and in 0.4.1 it wasn't."""
    line = _letter_spaced(text, size=size, spacing=spacing, gap=gap)
    file = _pdf(tmp_path / "a.pdf", f"{_page([PLAIN])} {line}")

    assert _value(file).split("\n") == [*LINES, text]


def test_one_letter_spaced_word_in_a_line_with_spaces(tmp_path: Path) -> None:
    line = "BT 20 600 Td /F1 9 Tf 2.2 Tc (NEW) Tj 0 Tc ( in this ) Tj 2.2 Tc (12) Tj 0 Tc ( part) Tj ET"
    assert _value(_pdf(tmp_path / "a.pdf", f"{_page([PLAIN])} {line}")) == "\n".join([*LINES, "NEW in this 12 part"])


def test_a_line_with_one_space_among_gaps(tmp_path: Path) -> None:
    """Typeset lines have a real space here and there. The gaps in them are spaces all the same."""
    line = "/F1 8 Tf [(the) -250 (same) -250 (answer to) -250 (each) -250 (question)] TJ"
    assert _value(_pdf(tmp_path / "a.pdf", _page([PLAIN + line]))) == "\n".join([*LINES, "the same answer to each question"])


def test_numbers_that_stand_by_themselves_stay_apart(tmp_path: Path) -> None:
    lines = [_by_gaps(line, gap=250, size=8) for line in ("1 2 3 4 5 6", "x y 7 8 9")]
    assert _value(_pdf(tmp_path / "a.pdf", _page(lines))) == "1 2 3 4 5 6\nx y 7 8 9"


def test_a_small_gap_in_a_line_with_spaces_is_none(tmp_path: Path) -> None:
    line = "/F1 8 Tf [(it costs 10) -200 (000 a year)] TJ"
    assert _value(_pdf(tmp_path / "a.pdf", _page([PLAIN + line]))) == "\n".join([*LINES, "it costs 10000 a year"])


def test_columns_are_judged_one_by_one(tmp_path: Path) -> None:
    """A letter-spaced heading beside a column of plain text in the same line."""
    beside = "BT 300 600 Td /F1 8 Tf 0 Tc [(what) -250 (it) -250 (costs)] TJ 90 0 Td (12) Tj 40 0 Td (7.50) Tj ET"
    for gap in (None, 250):
        heading = _letter_spaced("Tracked Title", size=8, spacing=0.25, gap=gap)
        file = _pdf(tmp_path / "a.pdf", f"{_page([PLAIN])} {heading} {beside}")
        assert _value(file).split("\n")[-1] == "Tracked Title what it costs 12 7.50"


def test_letter_spaced_numbers_in_columns(tmp_path: Path) -> None:
    """Beside a cell with real spaces, digits less than 3 points apart are one number, as in 0.4.1."""
    line = "BT /F1 8 Tf 2 Tc 20 600 Td (Two of them) Tj 150 0 Td (12) Tj 60 0 Td (7.50) Tj ET"
    file = _pdf(tmp_path / "a.pdf", f"{_page([PLAIN])} {line}")
    assert _value(file).split("\n")[-1] == "Two of them 12 7.50"


def _columns(characters: str, *, size: int, apart: float, x: int) -> str:
    """Each of *characters* in a column of its own, *apart* points from where the last one began."""
    places = ((char, x + at * apart) for at, char in enumerate(characters))
    return " ".join(f"BT /F1 {size} Tf {place:.2f} 600 Td ({char}) Tj ET" for char, place in places)


@pytest.mark.parametrize(("size", "apart"), [(8, 9), (12, 10.5), (12, 13), (36, 32)])
def test_digits_in_columns_beside_real_spaces_stay_apart(tmp_path: Path, size: int, apart: float) -> None:
    """`Very good 1 2 3`, the row of a questionnaire, isn't `Very good 123`."""
    line = f"BT /F1 {size} Tf 20 600 Td (Very good) Tj ET {_columns('123', size=size, apart=apart, x=300)}"
    assert _value(_pdf(tmp_path / "a.pdf", f"{_page([PLAIN])} {line}")).split("\n")[-1] == "Very good 1 2 3"


def test_digits_after_a_word_and_a_real_space_stay_apart(tmp_path: Path) -> None:
    line = "BT /F1 12 Tf 20 600 Td [(Score: 1) -300 (2) -300 (3)] TJ ET"
    assert _value(_pdf(tmp_path / "a.pdf", f"{_page([PLAIN])} {line}")).split("\n")[-1] == "Score: 1 2 3"


@pytest.mark.parametrize(
    ("before", "size", "apart"),
    [("", 6, 8.4), ("", 8, 11), ("", 8, 12), ("", 36, 54), ("In May", 8, 12), ("In May", 36, 54)],
)
def test_letters_in_columns_stay_apart(tmp_path: Path, before: str, size: int, apart: float) -> None:
    """The days above a calendar were `S MT WT F S`."""
    line = f"BT /F1 {size} Tf 20 600 Td ({before}) Tj ET {_columns('SMTWTFS', size=size, apart=apart, x=200)}"
    days = _value(_pdf(tmp_path / "a.pdf", f"{_page([PLAIN])} {line}")).split("\n")[-1]
    assert days == f"{before} S M T W T F S".strip()


def test_very_wide_letter_spacing_in_small_print_with_real_spaces(tmp_path: Path) -> None:
    line = _letter_spaced("Tracked Title", size=6, spacing=0.45, gap=None)
    assert _value(_pdf(tmp_path / "a.pdf", f"{_page([PLAIN])} {line}")).split("\n")[-1] == "Tracked Title"


def test_a_letter_spaced_cell_of_a_table(tmp_path: Path) -> None:
    boxes = "72 690 200 30 re S 272 690 200 30 re S "
    texts = "BT 80 700 Td /F1 9 Tf 2 Tc (Per month) Tj ET BT 280 700 Td 0 Tc [(or) -250 (each) -250 (year)] TJ ET"
    file = _pdf(tmp_path / "a.pdf", f"{boxes} {texts} {_page([PLAIN]).replace('720', '600')}")

    assert _value(file, mode="tables") == [[[["Per month", "or each year"]]]]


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
            self.chars = [
                {"text": char, "x0": at, "x1": at + 1, "top": 0, "size": 2, "upright": True}
                for at, char in enumerate(text)
            ]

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
