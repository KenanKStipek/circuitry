"""PDF text-extraction tool plugin via pdfplumber.

Optional dep: ``pdfplumber``. Install with
``pip install circuitry-cof[pdf_extract]``.
"""

from __future__ import annotations

import importlib.util
import logging
from collections.abc import Iterator
from dataclasses import dataclass
from itertools import groupby, pairwise
from operator import itemgetter
from pathlib import Path
from typing import Any

from ..core.output_limit import held_to_limit
from ..preflight import CheckResult
from .base import ToolResult
from .tool_params import Mode, Param, ToolParams

PARAMS = ToolParams(
    group="Pictures, sound and documents",
    about="Reads the text of a PDF.",
    modes=(
        Mode("text", "Gives the whole text."),
        Mode("per_page", "Gives a list with the text of each page."),
        Mode("tables", "Gives the tables on each page."),
    ),
    default_mode="text",
    takes=(
        Param("path", "text", "The path of the PDF.", needed=True),
        Param("pages", "list[int]", "Which pages. The first one is 1.", default_about="all of them"),
    ),
    extra="pdf_extract",
    example="""
- type: tool
  name: first_page
  provider: pdf_extract
  params:
    path: invoice.pdf
    pages: [1]
""",
)

# The library below pdfplumber warns of every odd font. Without a handler of its own, Python
# would print that on the terminal of whoever runs a document.
logging.getLogger("pdfminer").addHandler(logging.NullHandler())

#: Of ordinary text, one character in six is a space. With fewer than this share, the words of
#: a page stand apart by gaps alone, as LaTeX writes them.
_SHARE_OF_SPACES = 0.08
#: How much wider than the gaps between letters is a space then, measured against their size.
_GAP = 0.15
#: ``pdfplumber`` takes a gap for a space from 3 points on, whatever the size of the letters.
_POINTS = 3.0
#: From here on are the scripts that are written without spaces, such as Chinese and Japanese.
_WITHOUT_SPACES = "\u2e80"

_Char = dict[str, Any]


def _gap_between_words(page: Any) -> dict[str, float]:
    """The setting with which ``pdfplumber`` finds the words of *page*, if it needs one (#1202).
    It measures a gap against the ``size`` of the letter before it, and uses that for nothing
    else. So each letter gets as its size the widest gap that is no space there (#1266)."""
    texts = [char["text"] for char in page.chars]
    spaces = sum(text.isspace() for text in texts)
    without = sum(text >= _WITHOUT_SPACES for text in texts)
    if not texts or spaces >= _SHARE_OF_SPACES * len(texts) or without > len(texts) / 2:
        return {}
    for char, widest in list(_widest_gaps(page.chars)):
        char["size"] = widest
    return {"x_tolerance_ratio": 1}


def _widest_gaps(chars: list[_Char]) -> Iterator[tuple[_Char, float]]:
    """Each of *chars* with the widest gap after it, in points, that is no space."""
    from pdfplumber.utils import cluster_objects  # type: ignore[import-not-found]

    yield from [(char, _GAP * char["size"]) for char in chars if not char["upright"]]
    upright = [char for char in chars if char["upright"]]
    for cluster in cluster_objects(upright, itemgetter("top"), _POINTS):
        line = sorted(cluster, key=itemgetter("x0"))
        has_spaces = len(_between_spaces(line)) > 1
        for part in _parts(line):
            words = [(word, _letter_spacing(word, whole=has_spaces)) for word in _between_spaces(part)]
            by_gaps = sum(gap > wide + _GAP for word, wide in words for _, _, gap in _gaps(word))
            # Where the spaces are characters, a gap is one only if it would be for pdfplumber.
            at_least = _POINTS if by_gaps < len(words) else 0.0
            for word, wide in words:
                yield from [(char, max(at_least, (wide + _GAP) * char["size"])) for char in word]


def _gaps(chars: list[_Char]) -> Iterator[tuple[_Char, _Char, float]]:
    """Each two neighbours in a line, and the gap between them, measured against their size."""
    for char, after in pairwise(chars):
        yield char, after, (after["x0"] - char["x1"]) / (char["size"] or 1)


def _parts(line: list[_Char]) -> Iterator[list[_Char]]:
    """*line* cut where a gap is wider than a letter is high: between columns."""
    start = 0
    for at, (_, _, gap) in enumerate(_gaps(line), 1):
        if gap > 1:
            yield line[start:at]
            start = at
    yield line[start:]


def _between_spaces(part: list[_Char]) -> list[list[_Char]]:
    """What stands between the characters of *part* that are spaces."""
    groups = groupby(part, key=lambda char: char["text"].isspace())
    return [list(group) for is_space, group in groups if not is_space]


def _letter_spacing(word: list[_Char], *, whole: bool) -> float:
    """How far apart all characters of *word* are, against their size: 0 in ordinary text.
    If it isn't surely a *whole* word, only letters count, and four of them at least: digits
    that are all as far apart are more likely numbers."""
    gaps = [
        gap
        for char, after, gap in _gaps(word)
        if whole or (char["text"].isalpha() and after["text"].isalpha())
    ]
    return max(0.0, min(gaps)) if len(gaps) >= (1 if whole else 3) else 0.0


@dataclass(frozen=True)
class PdfExtractPlugin:
    name: str = "pdf_extract"

    def execute(
        self,
        *,
        params: dict[str, Any],
        timeout_seconds: int = 300,
    ) -> ToolResult:
        del timeout_seconds
        try:
            import pdfplumber  # type: ignore[import-not-found]
        except ImportError as exc:
            raise RuntimeError(
                "pdf_extract: pdfplumber not installed. "
                "Install with: pip install pdfplumber"
            ) from exc

        path = params.get("path")
        if not isinstance(path, str) or not path:
            raise ValueError("pdf_extract requires params['path'].")
        mode = str(params.get("mode") or "text").lower()
        if mode not in PARAMS.mode_names:
            raise ValueError(
                f"pdf_extract: mode must be text|per_page|tables, got {mode!r}"
            )

        page_filter = params.get("pages")
        if page_filter is not None and not isinstance(page_filter, list):
            raise ValueError("pdf_extract: params['pages'] must be a list of ints.")
        page_filter_set: set[int] | None = (
            {int(p) for p in page_filter} if page_filter else None
        )

        per_page_text: list[str] = []
        per_page_tables: list[list[list[Any]]] = []
        with pdfplumber.open(str(Path(path).expanduser())) as pdf:
            for i, page in enumerate(pdf.pages, start=1):
                if page_filter_set is not None and i not in page_filter_set:
                    continue
                gap = _gap_between_words(page)
                if mode == "tables":
                    in_cells = {f"text_{name}": value for name, value in gap.items()}
                    per_page_tables.append(page.extract_tables(in_cells) or [])
                else:
                    per_page_text.append(page.extract_text(**gap) or "")

        if mode == "text":
            value: Any = held_to_limit("\n".join(per_page_text), "pdf_extract: the text")
        elif mode == "per_page":
            value = per_page_text
        else:
            value = per_page_tables

        return ToolResult(
            value=value,
            raw={"path": path, "mode": mode, "pages": list(page_filter_set or [])},
            stdout=None, stderr=None, exit_code=None,
        )

    def check(self) -> CheckResult:
        if importlib.util.find_spec("pdfplumber") is None:
            return CheckResult(
                ok=False,
                missing=["library:pdfplumber"],
                message="pip install pdfplumber",
            )
        return CheckResult(ok=True, missing=[])
