#!/usr/bin/env python3
"""Build the Guidebook (docs/guidebook/) as one PDF and one EPUB, and as a file for print.

    python scripts/build-guidebook.py            # writes docs/guidebook/circuitry-guidebook.{pdf,epub}
    python scripts/build-guidebook.py --epub     # just the EPUB
    python scripts/build-guidebook.py --pdf      # just the PDF
    python scripts/build-guidebook.py --print    # just circuitry-guidebook-print.pdf, which it then checks
    python scripts/build-guidebook.py --out DIR  # somewhere else

Requires pandoc (3.x) and, for the two PDFs, xelatex; docs/guidebook/build.md
says with which packages and fonts.

The chapters stay ordinary GitHub-flavoured markdown; this script only
assembles them: the dedication, the acknowledgements and the preface of
`front.md`, the first chapter, the parts (Part II with its opening), the
appendices, and the index of `index-entries.yml`. It shifts every chapter
heading down one level so the parts are on top, and rewrites cross-chapter
links into in-book anchors and repo-relative links into GitHub URLs. A
picture's text in brackets becomes its caption. The page itself is
`guidebook/book.tex`.
"""

from __future__ import annotations

import argparse
import json
import math
import os
import re
import shutil
import subprocess
import sys
import tempfile
from collections.abc import Sequence
from datetime import datetime, timezone
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from guidebook import index as book_index
from guidebook import pages, pictures

ROOT = Path(__file__).resolve().parent.parent
GUIDEBOOK = ROOT / "docs" / "guidebook"
FIGURE = ROOT / "docs" / "assets" / "shape-of-the-language.svg"
ASSETS = ROOT / "docs" / "assets" / "guidebook"
COVER = ASSETS / "cover.png"
INDEX = GUIDEBOOK / "index-entries.yml"
PARTS_OF_THIS = Path(__file__).resolve().parent / "guidebook"
REPO_URL = "https://github.com/KenanKStipek/circuitry/blob/main/"

TITLE = "The Circuitry Guidebook"
SUBTITLE = "Cybernetic orchestration, one primitive at a time"

AUTHOR = "Kenan Stipek"
HOME_PAGE = "https://kenankstipek.github.io/circuitry/"
#: Stands on the page with the rights when the edition has one; its line is free until then.
ISBN = ""

FRONT = "front.md"
# What `front.md` consists of, as its comments name them, in this order.
FRONT_PIECES = ("dedication", "acknowledgements", "preface")

# The chapters by part; the first one stands before Part I. A part's opening,
# where it has one, is a file of its own whose first heading is the part's.
START = ["01-first-run.md"]
PARTS: list[tuple[str, list[str]]] = [
    (
        "The machine",
        [
            "02-prompt.md",
            "03-dynamic.md",
            "04-state.md",
            "05-tools.md",
            "06-errors.md",
        ],
    ),
    (
        "The machine steering itself",
        ["07-if.md", "08-loop.md", "09-reflector.md"],
    ),
    (
        "Documents and models",
        [
            "10-composition.md",
            "11-configuration.md",
            "12-trust.md",
            "13-complexity.md",
            "14-decomposition.md",
        ],
    ),
    (
        "Running it",
        [
            "15-running.md",
            "16-watching.md",
            "17-resuming.md",
            "18-testing.md",
            "19-embedding.md",
            "20-issue-to-pull-request.md",
        ],
    ),
]
OPENINGS = {"The machine steering itself": "part-2.md"}
APPENDICES = ["grammar.md", "options.md", "catalog.md", "glossary.md"]
ROMAN = ("I", "II", "III", "IV")

#: How many lines of a block stay together on a page of the PDF, see `room_for_blocks`.
#: Fifty-seven lines of code fill a page.
WHOLE, BEGINNING = 18, 8
#: How much higher a line of a table is than a line of code.
TABLE_LINE = 1.23
#: The signs that the text's face or that of the headings lacks.
SIGNS = "✗⚠✓≥∈⇒⇔⊕→↑↓▸◆"

Places = dict[str, list[book_index.Place]]

HEADING = re.compile(r"^(#{1,5})\s")
FENCE = re.compile(r"^ {0,3}(`{3,}|~{3,})(.*)$")
# A link's target, and what stands before it when it is a picture.
LINK = re.compile(r"(!\[[^\]]*)?\]\(([^)\s]+)\)")


def _slug(text: str) -> str:
    """GitHub-style anchor for a heading."""
    text = re.sub(r"[^\w\- ]", "", text.strip().lower())
    return re.sub(r"\s", "-", text)


def _shift_headings(md: str) -> str:
    """Move every heading down one level. A ``#`` line inside a fenced code
    block is a comment of the example, so it stays as it is."""
    out: list[str] = []
    fence = ""  # the marker that opened the block we are in
    for line in md.splitlines(keepends=True):
        marker = FENCE.match(line.rstrip("\r\n"))
        if fence:
            if (
                marker
                and marker.group(1).startswith(fence)
                and not marker.group(2).strip()
            ):
                fence = ""
        elif marker:
            fence = marker.group(1)
        elif HEADING.match(line):
            out.append("#")
        out.append(line)
    return "".join(out)


def _pin_chapter_anchor(md: str, anchor: str) -> str:
    """Give a (shifted) chapter heading the explicit id its links point at.

    Cross-chapter links use ``_slug``; pandoc derives heading ids with its own
    rules, which differ for titles with punctuation (an em dash gives ``--``
    here but ``-`` in pandoc 3.x), so the id is pinned rather than inferred.
    """
    return re.sub(
        r"^(## .+?)\s*$",
        lambda m: f"{m.group(1)} {{#{anchor}}}",
        md,
        count=1,
        flags=re.MULTILINE,
    )


def _chapter_title(md: str) -> str:
    for line in md.splitlines():
        if line.startswith("# "):
            return line[2:].strip()
    raise ValueError("chapter has no H1")


def _rewrite_links(md: str, chapter_anchors: dict[str, str]) -> str:
    def fix(match: re.Match[str]) -> str:
        picture, target = match.group(1), match.group(2)
        if picture is not None:  # pandoc puts the file itself into the book
            return f"{picture}]({(GUIDEBOOK / target).resolve()})"
        if target.startswith(("http://", "https://", "mailto:")):
            return match.group(0)
        path, _, fragment = target.partition("#")
        if path in chapter_anchors:  # another chapter
            return f"](#{fragment or chapter_anchors[path]})"
        if path == "" and fragment:  # same-chapter anchor
            return match.group(0)
        # a repo-relative file: resolve against docs/guidebook/ and point at GitHub
        resolved = (GUIDEBOOK / path).resolve()
        try:
            rel = resolved.relative_to(ROOT)
        except ValueError:
            return match.group(0)
        url = REPO_URL + rel.as_posix() + (f"#{fragment}" if fragment else "")
        return f"]({url})"

    return LINK.sub(fix, md)


def chapters() -> list[str]:
    """Every chapter's file, in the order of the book."""
    return [*START, *(name for _, names in PARTS for name in names)]


def version() -> str:
    """The version of Circuitry that the book describes."""
    text = (ROOT / "pyproject.toml").read_text(encoding="utf-8")
    match = re.search(r'(?m)^version\s*=\s*"([^"]+)"', text)
    if match is None:
        raise RuntimeError("pyproject.toml has no version")
    return match.group(1)


def _read(name: str, places: Places | None = None) -> str:
    """The file *name* of the guidebook, with the marks of the index at its *places*."""
    text = (GUIDEBOOK / name).read_text(encoding="utf-8")
    return book_index.mark(text, places.get(Path(name).stem, [])) if places else text


def front_matter(places: Places | None = None) -> dict[str, str]:
    """The pieces of `front.md`: each follows a comment with its name."""
    text = _read(FRONT, places)
    parts = re.split(r"^<!-- (\w+) -->\n", text, flags=re.MULTILINE)
    pieces = {
        name: body.strip() for name, body in zip(parts[1::2], parts[2::2], strict=True)
    }
    if tuple(pieces) != FRONT_PIECES:
        raise ValueError(f"{FRONT} has {tuple(pieces)}, not {FRONT_PIECES}")
    return pieces


def _latex(raw: str) -> str:
    return "```{=latex}\n" + raw + "\n```\n\n"


def _ask_for_room(out: list[str], start: int, lines: int) -> None:
    """Asks for the room of the block *out[start:]*, which takes that many
    *lines*: above it, or above the heading that stands right above it, which
    would stay alone at the end of the page otherwise."""
    room = (lines if lines <= WHOLE else BEGINNING) + 1
    above = start
    while above and not out[above - 1].strip():
        above -= 1
    if above and HEADING.match(out[above - 1]):
        start, room = above - 1, room + 4
    out.insert(start, "\n" + _latex(f"\\roomfor{{{room}}}"))


def _table_lines(rows: list[str]) -> int:
    """About as many lines of code as the table *rows* takes in the PDF, with
    what wraps in the columns that `pages.column_widths` gives it."""
    cells = [[cell.strip() for cell in re.split(r"(?<!\\)\|", row.strip()[1:-1])] for row in rows]
    del cells[1]  # the dashes
    widths = pages.column_widths(cells)
    if widths is None:
        lines = len(cells)
    else:
        lines = sum(max(math.ceil(pages.width(cell) / width) for cell, width in zip(row, widths, strict=True)) for row in cells)
    return math.ceil(TABLE_LINE * lines) + 1


def room_for_blocks(md: str) -> str:
    """*md* with the room that each code block and each table needs asked for
    above it, for the PDF: one of up to `WHOLE` lines stays on one page, and a
    longer one is not split in its first `BEGINNING` lines."""
    out: list[str] = []
    fence, start, raw = "", 0, False
    rows: list[str] = []
    for line in [*md.splitlines(keepends=True), ""]:
        if not fence and line.startswith("|"):
            rows.append(line)
        elif rows:
            _ask_for_room(out, len(out) - len(rows), _table_lines(rows))
            rows = []
        marker = FENCE.match(line.rstrip("\r\n"))
        if not fence and marker:
            fence, start = marker.group(1), len(out)
            raw = marker.group(2).strip().startswith("{=")
        elif (
            marker and marker.group(1).startswith(fence) and not marker.group(2).strip()
        ):
            fence = ""
            if not raw:
                _ask_for_room(out, start, len(out) - start - 1)
        out.append(line)
    return "".join(out)


def _unnumbered(md: str) -> str:
    """*md* with its (shifted) chapter headings out of the numbering. LaTeX
    leaves the last numbered chapter in the page's head there, so say which."""
    return re.sub(
        r"^## (.+?)\s*$",
        lambda m: f"## {m[1]} {{-}}\n\n" + _latex(f"\\markboth{{{m[1]}}}{{{m[1]}}}").rstrip(),
        md,
        flags=re.MULTILINE,
    )


def assemble(
    include_figure: Path | None,
    *,
    for_epub: bool = False,
    paper: bool = False,
    entries: Sequence[book_index.Entry] = (),
) -> str:
    """The whole book as one Markdown text, with the marks for the *entries* of the index.

    LaTeX numbers the chapters itself. An EPUB's readers and pandoc would begin
    again at 1 in every part, while the text says "chapter 8", so *for_epub*
    writes the numbers into the headings. An EPUB has no pages either, so its
    index is a part of this text. *paper* is for the edition without links.
    """
    places = book_index.places_by_chapter(entries)
    anchors = {name: _slug(_chapter_title(_read(name))) for name in [*chapters(), *APPENDICES]}
    # What stands in the book without a number of its own.
    anchors[FRONT] = "about-this-book"
    anchors["README.md"] = "about-this-book"
    for name in OPENINGS.values():
        opening = _read(name)
        anchors[name] = _slug(_chapter_title(opening.replace("## ", "# ").split("\n", 1)[1]))

    def chapter(name: str, number: str) -> str:
        md = _shift_headings(_read(name, places))
        md = _pin_chapter_anchor(md, anchors[name])
        if for_epub:
            md = re.sub(r"^## ", f"## {number}. ", md, count=1, flags=re.MULTILINE)
        md = _rewrite_links(md, anchors).strip() + "\n\n"
        if for_epub:
            return md
        name = Path(name).stem
        return _latex(f"\\chapterbegins{{{name}}}") + md + _latex(f"\\chapterends{{{name}}}")

    front = front_matter(places)

    def front_piece(name: str) -> str:
        return _rewrite_links(_unnumbered(_shift_headings(front[name])), anchors) + "\n\n"

    out = [f'---\ntitle: "{TITLE}"\nsubtitle: "{SUBTITLE}"\nauthor: "{AUTHOR}"\nlang: en-US\n---\n\n']
    if for_epub:  # the PDF has both on pages of their own: `_latex_front`
        out.append(f"## The version {{- .unlisted}}\n\n{_rights()}\n\n")
        out.append(f"## Dedication {{- .unlisted}}\n\n{front['dedication']}\n\n")
    out.append(front_piece("acknowledgements"))
    if not for_epub:
        out.append(_latex("\\cleardoublepage\n{\\blacklinks\\tableofcontents}"))
    out.append(front_piece("preface"))
    if paper:
        out.append(f"{WHERE_THE_FILES_ARE}\n\n")
    if include_figure is not None and for_epub:
        out.append(f"![Circuitry — the shape of the language]({include_figure})\n\n")
    elif include_figure is not None:
        out.append(_latex(f"\\sidewayspage{{{include_figure}}}"))
    if not for_epub:
        out.append(_latex("\\mainmatter"))

    numbers = iter(range(1, 100))
    out += [chapter(name, str(next(numbers))) for name in START]
    for roman, (part, names) in zip(ROMAN, PARTS, strict=True):
        out.append(f"# Part {roman}. {part}\n\n" if for_epub else f"# {part}\n\n")
        if part in OPENINGS:
            title, _, body = _read(OPENINGS[part], places).partition("\n")
            if title != f"# Part {roman}. {part}":
                raise ValueError(f"{OPENINGS[part]} does not open Part {roman}: {title}")
            out.append(_rewrite_links(_unnumbered(body), anchors).strip() + "\n\n")
        out += [chapter(name, str(next(numbers))) for name in names]
    # Appendices: LaTeX letters them (A, B, …). Written out for it, because
    # pandoc's own heading would put the page after this one in the contents.
    if for_epub:
        out.append("# Appendices {-}\n\n")
    else:
        out.append(
            _latex(
                "\\cleardoublepage\\phantomsection\n"
                "\\addcontentsline{toc}{part}{Appendices}\\part*{Appendices}\n"
                "\\appendix"
            )
        )
    out += [chapter(name, "ABCDEFG"[i]) for i, name in enumerate(APPENDICES)]
    if for_epub and entries:
        out.append(f"## Index {{-}}\n\n{INDEX_HINT}\n\n::: index\n\n")
        out.append(book_index.to_markdown(entries, _chapter_labels()) + "\n:::\n")
    return "".join(out)


#: What a chapter is called in the index of the EPUB, which has no pages to name.
def _chapter_labels() -> dict[str, str]:
    labels = {Path(FRONT).stem: "front"}
    numbers = iter(range(1, 100))
    labels |= {Path(name).stem: str(next(numbers)) for name in START}
    for roman, (part, names) in zip(ROMAN, PARTS, strict=True):
        if part in OPENINGS:
            labels[Path(OPENINGS[part]).stem] = f"Part {roman}"
        labels |= {Path(name).stem: str(next(numbers)) for name in names}
    return labels | {Path(name).stem: "ABCDEFG"[i] for i, name in enumerate(APPENDICES)}


INDEX_HINT = "The numbers are those of the chapters, and lead to the place in them."
WHERE_THE_FILES_ARE = (
    "**Files and addresses.** This edition is on paper, so what a link would lead to stands in brackets: "
    "a page of this book, a file, or an address on the web. The files are in Circuitry's repository, "
    "<https://github.com/KenanKStipek/circuitry>. Those whose names begin with `examples/` are in its "
    "folder `docs/guidebook`."
)


def _rights() -> str:
    """What the page behind the title says, in the paragraphs of Markdown and of LaTeX alike."""
    today = datetime.now(timezone.utc)
    license_ = (
        "The text and the examples are under the MIT license, like the rest of Circuitry's repository. "
        "You may use, copy and change them, as long as the notice of the license stays with them."
    )
    edition = (
        f"First edition, {today:%B %Y}. This book describes Circuitry {version()}. "
        f"The newest edition is at <{HOME_PAGE}>."
    )
    return f"© {today.year} {AUTHOR}\n\n{license_}\n\n{edition}"


def _latex_front() -> str:
    """The first pages of the PDF, up to the dedication: half title, title, rights."""
    dedication = front_matter()["dedication"].strip("*")
    rights = re.sub(r"<(https?://[^>]+)>", r"\\url{\1}", _rights())
    isbn = f"ISBN {ISBN}" if ISBN else "\\strut"
    return (
        f"\\halftitle{{{TITLE}}}\n"
        f"\\titlepageof{{The\\\\Circuitry\\\\Guidebook}}{{{SUBTITLE}}}{{{AUTHOR}}}\n"
        f"\\rightspage{{{rights}\n\n{isbn}\n\n"
        "Set in Charter, Nunito Sans and DejaVu Sans Mono, with Pandoc and XeTeX.}\n"
        f"\\dedicationpage{{{dedication}}}\n"
    )


EPUB_CSS = """
body { font-family: Georgia, serif; line-height: 1.5; }
code, pre { font-family: "DejaVu Sans Mono", Menlo, Consolas, monospace; font-size: 0.85em; }
pre { white-space: pre-wrap; word-wrap: break-word; padding: 0.6em; border: 1px solid #ccc; }
blockquote { color: #555; border-left: 3px solid #ccc; padding-left: 1em; margin-left: 0; }
table { border-collapse: collapse; font-size: 0.9em; }
th, td { border: 1px solid #ccc; padding: 0.3em 0.5em; vertical-align: top; }
h1 { page-break-before: always; }
.index { column-width: 16em; }
.index ul { list-style: none; padding-left: 1.2em; margin: 0; }
.index li p { margin: 0; }
"""


def _find_chrome() -> str | None:
    for name in ("chromium", "chromium-browser", "google-chrome", "chrome"):
        found = shutil.which(name)
        if found:
            return found
    for candidate in sorted(
        Path("/opt/pw-browsers").glob("chromium-*/chrome-linux/chrome")
    ):
        return str(candidate)
    return None


def _rasterise(svg: Path, png: Path) -> bool:
    """SVG → PNG via rsvg-convert, else headless Chromium (trimmed), else give up."""
    rsvg = shutil.which("rsvg-convert")
    if rsvg:
        subprocess.run(
            [rsvg, "-z", "2", "-o", str(png), str(svg)],
            check=False,
            capture_output=True,
        )
        return png.exists()
    chrome = _find_chrome()
    if chrome is None:
        return False
    width, height = 1548, 729
    match = re.search(
        r'viewBox="([-\d.]+) ([-\d.]+) ([\d.]+) ([\d.]+)"',
        svg.read_text(encoding="utf-8"),
    )
    if match:
        width, height = int(float(match.group(3))), int(float(match.group(4)))
    subprocess.run(
        [
            chrome,
            "--headless",
            "--no-sandbox",
            "--disable-gpu",
            "--hide-scrollbars",
            "--force-device-scale-factor=2",
            f"--window-size={width + 40},{height + 40}",
            f"--screenshot={png}",
            svg.resolve().as_uri(),
        ],
        check=False,
        capture_output=True,
    )
    convert = shutil.which("magick") or shutil.which("convert")
    if png.exists() and convert:
        subprocess.run(
            [convert, str(png), "-trim", "+repage", str(png)],
            check=False,
            capture_output=True,
        )
    return png.exists()


def _run(command: list[str], *, cwd: Path | None = None, stdin: str | None = None) -> str:
    done = subprocess.run(command, cwd=cwd, input=stdin, capture_output=True, text=True, check=False)
    if done.returncode:
        sys.exit(f"{command[0]} failed:\n{(done.stdout + done.stderr)[-4000:]}")
    return done.stdout


def _read_by_pandoc(md: str, work: Path) -> pages.Node:
    # Heading ids by GitHub's rule, which the chapters' links go by.
    command = ["pandoc", "--from", "markdown+smart+gfm_auto_identifiers", "--to", "json"]
    return json.loads(_run(command, cwd=work, stdin=md))


def _build_epub(target: Path, work: Path, entries: Sequence[book_index.Entry]) -> None:
    figure: Path | None = work / "shape-of-the-language.png"
    if figure is not None and not _rasterise(FIGURE, figure):
        figure = None
        print("figure: skipped (no rsvg-convert or Chromium found)", file=sys.stderr)
    document = _read_by_pandoc(assemble(figure, for_epub=True, entries=entries), work)
    document = pages.with_marks(document, lambda number: {"t": "Span", "c": [[f"ix{number}", [], []], []]})
    css = work / "epub.css"
    css.write_text(EPUB_CSS, encoding="utf-8")
    options = ["--toc", "--toc-depth=2", "--top-level-division=part", "--epub-chapter-level=2"]
    options += [f"--css={css}", f"--epub-cover-image={COVER}"]
    options.append(f"--highlight-style={PARTS_OF_THIS / 'screen.theme'}")
    _run(["pandoc", "--from", "json", "--to", "epub3", *options, "-o", str(target)], cwd=work, stdin=json.dumps(document))


def _build_pdf(target: Path, work: Path, entries: Sequence[book_index.Entry], *, paper: bool) -> None:
    """Writes the PDF for the screen, or with *paper* the one for print."""

    def picture(source: Path) -> str:
        """The picture *source* as a file that XeTeX takes, in gray for *paper*."""
        if source.suffix != ".svg" and not paper:
            return str(source)
        made = work / (source.stem + (".pdf" if source.suffix == ".svg" else source.suffix))
        if source.suffix != ".svg":
            pictures.photo_to_gray(source, made)
        else:
            pictures.to_pdf(source, made)
            if paper:
                pictures.to_gray(made)
        return made.name

    figure = work / FIGURE.name
    figure.write_text(pictures.for_paper(FIGURE.read_text(encoding="utf-8"), gray=paper), encoding="utf-8")
    text = room_for_blocks(assemble(Path(picture(figure)), paper=paper, entries=entries))
    hidden: list[str] = []
    document = pages.for_pages(
        _read_by_pandoc(text, work),
        hidden,
        pictures=lambda name: picture(Path(name)),
        repository=REPO_URL,
        paper=paper,
    )
    (work / "first.tex").write_text(_latex_front(), encoding="utf-8")
    options = [f"--template={PARTS_OF_THIS / 'book.tex'}", "--top-level-division=part"]
    options.append(f"--highlight-style={PARTS_OF_THIS / ('print.theme' if paper else 'screen.theme')}")
    options += [f"--variable=fonts:{ASSETS / 'fonts'}", f"--variable=loop:{picture(ASSETS / 'part-loop.svg')}"]
    options += [f"--variable=signs:{sign}" for sign in SIGNS]
    if paper:
        options.append("--variable=paper")
    latex = _run(["pandoc", "--from", "json", "--to", "latex", *options], cwd=work, stdin=json.dumps(document))
    # With a rule only below its last page, longtable may take a last row to the next page without the table's head.
    latex = latex.replace(r"\endlastfoot", r"\endfoot")
    (work / "book.tex").write_text(pages.show_hidden(latex, hidden), encoding="utf-8")
    _typeset(work, entries)
    shutil.copyfile(work / "book.pdf", target)


def _typeset(work: Path, entries: Sequence[book_index.Entry]) -> None:
    """Runs XeTeX on `book.tex`, and once more with less space between the
    paragraphs of the chapters that end with a few lines on a page of their own."""
    tighter: set[str] = set()
    short = _settle(work, entries, tighter)
    if short:
        _settle(work, entries, short)
        # Where that didn't bring the lines back, it isn't worth it.
        tighter = short - _short_ends(work)
        _settle(work, entries, tighter)
    log = (work / "book.log").read_text(encoding="utf-8", errors="replace")
    wide = [line for line in log.splitlines() if (m := OVERFULL.match(line)) and float(m[1]) > 1]
    missing = sorted({line for line in log.splitlines() if line.startswith("Missing character")})
    if wide or missing:
        print("\n".join(["these don't fit, or aren't in the face:", *wide, *missing]), file=sys.stderr)


def _settle(work: Path, entries: Sequence[book_index.Entry], tighter: set[str]) -> set[str]:
    """Runs XeTeX until the numbers of the pages stay, and writes the index in between.
    Returns what `_short_ends` says of the result."""
    (work / "tighter.tex").write_text("".join(f"\\tighter{{{name}}}\n" for name in sorted(tighter)), encoding="utf-8")
    before = ""
    for _ in range(6):
        _run(["xelatex", "-interaction=nonstopmode", "-halt-on-error", "book.tex"], cwd=work)
        aux = (work / "book.aux").read_text(encoding="utf-8")
        if aux == before:
            return _short_ends(work)
        before = aux
        found = {int(number): page for number, page in re.findall(r"\\ixat\{(\d+)\}\{(\w+)\}", aux)}
        written = book_index.to_latex(entries, found, pages.latex_text, pages.latex_code)
        index = f"\\begin{{theguideindex}}\n{written}\\end{{theguideindex}}\n"
        (work / "book-index.tex").write_text(index, encoding="utf-8")
    sys.exit("the numbers of the pages don't settle")


def _short_ends(work: Path) -> set[str]:
    """The chapters whose last page has less than `SHORT_END` points of text."""
    aux = (work / "book.aux").read_text(encoding="utf-8")
    top = 720 - 0.8 * 72
    ends = re.findall(r"\\lastline\{([\w-]+)\}\{(\d+)\}", aux)
    return {name for name, height in ends if top - int(height) / 65781.76 < SHORT_END}


SHORT_END = 140
OVERFULL = re.compile(r"Overfull \\hbox \(([\d.]+)pt too wide\)")


def build(out_dir: Path, *, pdf: bool, epub: bool, paper: bool = False) -> None:
    for program, needed in (("pandoc", True), ("xelatex", pdf or paper), ("rsvg-convert", pdf or paper)):
        if needed and shutil.which(program) is None:
            sys.exit(f"{program} is required: docs/guidebook/build.md says for what")
    # pandoc and XeTeX run in a folder of their own, so a relative path would lead elsewhere.
    out_dir = out_dir.resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    entries = book_index.load(INDEX)
    wrong = book_index.problems(entries, {path.stem: path.read_text(encoding="utf-8") for path in GUIDEBOOK.glob("*.md")})
    if wrong:
        sys.exit("\n".join([f"{INDEX.name}:", *wrong]))
    for wanted, name in ((epub, "circuitry-guidebook.epub"), (pdf, "circuitry-guidebook.pdf"), (paper, PRINT_NAME)):
        if not wanted:
            continue
        # XeTeX's files stay for a look when this is set.
        kept = os.environ.get("GUIDEBOOK_WORK")
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(kept or tmp).resolve()
            work.mkdir(parents=True, exist_ok=True)
            if name.endswith(".epub"):
                _build_epub(out_dir / name, work, entries)
            else:
                _build_pdf(out_dir / name, work, entries, paper=name == PRINT_NAME)
        print(f"wrote {out_dir / name}")
    if paper:
        from guidebook.press import main as check

        check([str(out_dir / PRINT_NAME)])


PRINT_NAME = "circuitry-guidebook-print.pdf"


def main() -> None:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument(
        "--out",
        type=Path,
        default=GUIDEBOOK,
        help="output directory (default: docs/guidebook)",
    )
    parser.add_argument("--pdf", action="store_true", help="build only the PDF")
    parser.add_argument("--epub", action="store_true", help="build only the EPUB")
    parser.add_argument(
        "--print", action="store_true", dest="paper", help=f"build only {PRINT_NAME}, and check it"
    )
    args = parser.parse_args()
    both = not (args.pdf or args.epub or args.paper)
    build(args.out, pdf=args.pdf or both, epub=args.epub or both, paper=args.paper)


if __name__ == "__main__":
    main()
