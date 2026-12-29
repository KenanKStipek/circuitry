"""PDF text-extraction tool plugin via pdfplumber.

Optional dep: ``pdfplumber``. Install with
``pip install circuitry-cof[pdf_extract]``.
"""

from __future__ import annotations

import importlib.util
import logging
from dataclasses import dataclass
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
#: How wide a gap is a space then, measured against the size of the letters.
_GAP = 0.15
#: From here on are the scripts that are written without spaces, such as Chinese and Japanese.
_WITHOUT_SPACES = "\u2e80"


def _gap_between_words(page: Any) -> dict[str, float]:
    """The setting with which ``pdfplumber`` finds the words of *page*, if it needs one (#1202).
    By itself it takes a gap for a space from 3 points on, whatever the size of the letters."""
    texts = [char["text"] for char in page.chars]
    spaces = sum(text.isspace() for text in texts)
    without = sum(text >= _WITHOUT_SPACES for text in texts)
    if not texts or spaces >= _SHARE_OF_SPACES * len(texts) or without > len(texts) / 2:
        return {}
    return {"x_tolerance_ratio": _GAP}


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
