#!/usr/bin/env python3
"""Build the Guidebook (docs/guidebook/) as one PDF and one EPUB.

    python scripts/build-guidebook.py            # writes docs/guidebook/circuitry-guidebook.{pdf,epub}
    python scripts/build-guidebook.py --epub     # just the EPUB
    python scripts/build-guidebook.py --pdf      # just the PDF
    python scripts/build-guidebook.py --out DIR  # somewhere else

Requires pandoc (3.x) and, for the PDF, xelatex with the DejaVu fonts. The
EPUB cover is rendered from the shape-of-the-language figure with ImageMagick
when it is available and skipped otherwise.

The chapters stay ordinary GitHub-flavoured markdown; this script only
assembles them: the dedication, the acknowledgements and the preface of
`front.md`, the first chapter, the parts (Part II with its opening), and the
appendices. It shifts every chapter heading down one level so the parts are on
top, and rewrites cross-chapter links into in-book anchors and repo-relative
links into GitHub URLs. A picture's text in brackets becomes its caption;
pandoc needs rsvg-convert to put a chapter's pictures into the PDF.
"""

from __future__ import annotations

import argparse
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
GUIDEBOOK = ROOT / "docs" / "guidebook"
FIGURE = ROOT / "docs" / "assets" / "shape-of-the-language.svg"
REPO_URL = "https://github.com/KenanKStipek/circuitry/blob/main/"

TITLE = "The Circuitry Guidebook"
SUBTITLE = "Cybernetic orchestration, one primitive at a time"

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
WHOLE, BEGINNING = 18, 8
#: About as many characters stand in a line of the PDF's text.
LINE = 80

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


def front_matter() -> dict[str, str]:
    """The pieces of `front.md`: each follows a comment with its name."""
    text = (GUIDEBOOK / FRONT).read_text(encoding="utf-8")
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
    """About as many lines as the table *rows* takes in the PDF. If one of them
    is longer than pandoc's 72 columns, the dashes of the second row say how
    wide each column is, and what doesn't fit into it wraps."""
    cells = [re.split(r"(?<!\\)\|", row.strip()[1:-1]) for row in rows]
    dashes = [cell.count("-") for cell in cells[1]]
    share = [LINE * count // sum(dashes) for count in dashes]
    widths = share if max(map(len, rows)) > 72 else [LINE] * len(dashes)

    def lines(row: list[str]) -> int:
        return max(-(-len(cell.strip()) // width) for cell, width in zip(row, widths, strict=True))

    return 2 + sum(map(lines, cells))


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
        lambda m: (
            f"## {m.group(1)} {{-}}\n\n"
            + _latex(f"\\markright{{\\MakeUppercase{{{m.group(1)}}}}}").rstrip()
        ),
        md,
        flags=re.MULTILINE,
    )


def assemble(include_figure: Path | None, *, for_epub: bool = False) -> str:
    """The whole book as one Markdown text.

    LaTeX numbers the chapters itself. An EPUB's readers and pandoc would begin
    again at 1 in every part, while the text says "chapter 8", so *for_epub*
    writes the numbers into the headings.
    """
    anchors = {
        name: _slug(_chapter_title((GUIDEBOOK / name).read_text(encoding="utf-8")))
        for name in [*chapters(), *APPENDICES]
    }
    # What stands in the book without a number of its own.
    anchors[FRONT] = "about-this-book"
    anchors["README.md"] = "about-this-book"
    for name in OPENINGS.values():
        opening = (GUIDEBOOK / name).read_text(encoding="utf-8")
        anchors[name] = _slug(
            _chapter_title(opening.replace("## ", "# ").split("\n", 1)[1])
        )

    def chapter(name: str, number: str) -> str:
        md = _shift_headings((GUIDEBOOK / name).read_text(encoding="utf-8"))
        md = _pin_chapter_anchor(md, anchors[name])
        if for_epub:
            md = re.sub(r"^## ", f"## {number}. ", md, count=1, flags=re.MULTILINE)
        return _rewrite_links(md, anchors).strip() + "\n\n"

    front = front_matter()
    title_block = (
        "---\n"
        f'title: "{TITLE}"\n'
        f'subtitle: "{SUBTITLE}"\n'
        'author: "Kenan Stipek"\n'
        "lang: en-US\n"
        "---\n\n"
    )
    out = [title_block]
    if for_epub:  # the PDF has both before its contents: `_latex_front`
        out.append(f"## The version {{- .unlisted}}\n\n{_edition()}\n\n")
        out.append(f"## Dedication {{- .unlisted}}\n\n{front['dedication']}\n\n")
    for piece in ("acknowledgements", "preface"):
        md = _unnumbered(_shift_headings(front[piece]))
        out.append(_rewrite_links(md, anchors) + "\n\n")
    if include_figure is not None:
        out.append(f"![Circuitry — the shape of the language]({include_figure})\n\n")

    numbers = iter(range(1, 100))
    out += [chapter(name, str(next(numbers))) for name in START]
    for roman, (part, names) in zip(ROMAN, PARTS, strict=True):
        out.append(f"# Part {roman}. {part}\n\n" if for_epub else f"# {part}\n\n")
        if part in OPENINGS:
            opening = (GUIDEBOOK / OPENINGS[part]).read_text(encoding="utf-8")
            title, _, body = opening.partition("\n")
            if title != f"# Part {roman}. {part}":
                raise ValueError(
                    f"{OPENINGS[part]} does not open Part {roman}: {title}"
                )
            out.append(_rewrite_links(_unnumbered(body), anchors).strip() + "\n\n")
        out += [chapter(name, str(next(numbers))) for name in names]
    # Appendices: LaTeX letters them (A, B, …). Written out for it, because
    # pandoc's own heading would put the page after this one in the contents.
    if for_epub:
        out.append("# Appendices {-}\n\n")
    else:
        out.append(
            _latex(
                "\\clearpage\\phantomsection\n"
                "\\addcontentsline{toc}{part}{Appendices}\\part*{Appendices}\n"
                "\\appendix"
            )
        )
    out += [chapter(name, "ABCDEFG"[i]) for i, name in enumerate(APPENDICES)]
    return "".join(out)


def _edition() -> str:
    return (
        f"This book describes Circuitry {version()}. The newest edition is at "
        "<https://kenankstipek.github.io/circuitry/>."
    )


def _latex_front() -> str:
    """What stands between the title page and the contents of the PDF: the
    version on the second page, and the dedication on the third."""
    dedication = front_matter()["dedication"].strip("*")
    return (
        "\\thispagestyle{empty}\\vspace*{\\fill}\n"
        f"\\noindent This book describes Circuitry {version()}. \\\\"
        "The newest edition is at \\url{https://kenankstipek.github.io/circuitry/}.\n"
        "\\clearpage\\thispagestyle{empty}\\vspace*{0.25\\textheight}\n"
        f"\\begin{{center}}\\itshape {dedication}\\end{{center}}\n"
        "\\clearpage\n"
    )


LATEX_HEADER = r"""
\usepackage{fvextra}
% Code blocks use rigid spaces, so an overlong line wraps instead of squeezing
% its spaces and breaking column alignment (inline code keeps normal spacing).
\newfontfamily\codefont{DejaVu Sans Mono}[WordSpace={1,0,0},Scale=MatchLowercase]
\DefineVerbatimEnvironment{Highlighting}{Verbatim}{breaklines,breakanywhere,commandchars=\\\{\},fontsize=\small,formatcom=\codefont}
% Plain code blocks (the grammar shapes) get the same wrapping, so a long line
% breaks instead of running off the page.
\RecustomVerbatimEnvironment{verbatim}{Verbatim}{breaklines,breakanywhere,fontsize=\small,formatcom=\codefont}
\usepackage{etoolbox}
\usepackage{microtype}
\setlength{\emergencystretch}{3em}
% Room for the numbers of chapters and sections from 10 on in the contents.
\makeatletter
\patchcmd{\l@chapter}{1.5em}{2em}{}{}
\renewcommand*\l@section{\@dottedtocline{1}{2em}{3.6em}}
% A new page, unless that many lines of code still fit on this one.
\newcommand{\roomfor}[1]{\par\penalty-100\begingroup
  \dimen@=#1\baselineskip \dimen@ii=\pagegoal \advance\dimen@ii-\pagetotal
  \ifdim\dimen@>\dimen@ii \ifdim\dimen@ii>\z@ \vfil\fi \break\fi\endgroup}
\makeatother
% The serif and the oblique mono lack a few symbols the guidebook leans on;
% borrow them from DejaVu Sans, which has the full Dingbats/Misc Symbols blocks.
\usepackage{newunicodechar}
\newfontfamily\symbolfont{DejaVu Sans}
\newunicodechar{✗}{{\symbolfont ✗}}
\newunicodechar{⚠}{{\symbolfont ⚠}}
\newunicodechar{⊕}{{\symbolfont ⊕}}
"""

EPUB_CSS = """
body { font-family: Georgia, serif; line-height: 1.5; }
code, pre { font-family: "DejaVu Sans Mono", Menlo, Consolas, monospace; font-size: 0.85em; }
pre { white-space: pre-wrap; word-wrap: break-word; padding: 0.6em; border: 1px solid #ccc; }
blockquote { color: #555; border-left: 3px solid #ccc; padding-left: 1em; margin-left: 0; }
table { border-collapse: collapse; font-size: 0.9em; }
th, td { border: 1px solid #ccc; padding: 0.3em 0.5em; vertical-align: top; }
h1 { page-break-before: always; }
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


def _cover_font() -> str:
    """DejaVu Sans as a file, where fontconfig knows one: an ImageMagick that was
    built without fontconfig, as on a Mac, doesn't find it by its name."""
    match = shutil.which("fc-match")
    if match is not None:
        asked = [match, "-f", "%{file}", "DejaVu Sans"]
        found = subprocess.run(asked, capture_output=True, text=True, check=False).stdout
        if Path(found).is_file():
            return found
    return "DejaVu-Sans"


def _render_cover(workdir: Path, figure_png: Path | None) -> Path | None:
    """Compose a portrait cover from the figure; None when ImageMagick is missing."""
    convert = shutil.which("magick") or shutil.which("convert")
    if convert is None:
        return None
    cover = workdir / "cover.png"
    font = _cover_font()
    cmd = [
        convert,
        "-size",
        "1600x2400",
        "xc:#121212",
        "-fill",
        "#e8e8e8",
        "-gravity",
        "north",
        "-font",
        font,
        "-pointsize",
        "110",
        "-annotate",
        "+0+300",
        "The Circuitry",
        "-pointsize",
        "110",
        "-annotate",
        "+0+430",
        "Guidebook",
        "-pointsize",
        "40",
        "-fill",
        "#9a9a9a",
        "-annotate",
        "+0+620",
        SUBTITLE,
    ]
    if figure_png is not None and figure_png.exists():
        cmd += [
            "(",
            str(figure_png),
            "-resize",
            "1440x",
            ")",
            "-gravity",
            "center",
            "-geometry",
            "+0+150",
            "-composite",
        ]
    cmd += [
        "-fill",
        "#9a9a9a",
        "-gravity",
        "south",
        "-font",
        font,
        "-pointsize",
        "40",
        "-annotate",
        "+0+220",
        "Kenan Stipek",
        str(cover),
    ]
    try:
        subprocess.run(cmd, check=True, capture_output=True)
    except (subprocess.CalledProcessError, OSError) as exc:
        said = exc.stderr.decode() if isinstance(exc, subprocess.CalledProcessError) else str(exc)
        print(f"cover: skipped: {said.strip()}", file=sys.stderr)
        return None
    return cover


def build(out_dir: Path, *, pdf: bool, epub: bool) -> None:
    if shutil.which("pandoc") is None:
        sys.exit("pandoc is required: https://pandoc.org/installing.html")
    out_dir.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        figure_png: Path | None = work / "shape-of-the-language.png"
        if not (
            FIGURE.exists()
            and figure_png is not None
            and _rasterise(FIGURE, figure_png)
        ):
            figure_png = None
            print(
                "figure: skipped (no rsvg-convert or Chromium found)", file=sys.stderr
            )
        book = work / "book.md"

        common = [
            "pandoc",
            str(book),
            "--from",
            # Heading ids by GitHub's rule, which the chapters' links go by.
            "markdown+smart+gfm_auto_identifiers",
            "--toc",
            "--toc-depth=2",
            "--top-level-division=part",
            "--resource-path",
            str(work),
        ]
        if epub:
            book.write_text(assemble(figure_png, for_epub=True), encoding="utf-8")
            css = work / "epub.css"
            css.write_text(EPUB_CSS, encoding="utf-8")
            target = out_dir / "circuitry-guidebook.epub"
            cmd = [
                *common,
                "--to",
                "epub3",
                "--epub-chapter-level=2",
                "--css",
                str(css),
                "-o",
                str(target),
            ]
            cover = _render_cover(work, figure_png)
            if cover:
                cmd += ["--epub-cover-image", str(cover)]
            subprocess.run(cmd, check=True)
            print(f"wrote {target}")
        if pdf:
            if shutil.which("xelatex") is None:
                sys.exit("xelatex is required for the PDF (TeX Live with fontspec)")
            text = room_for_blocks(assemble(figure_png))
            book.write_text(text, encoding="utf-8")
            front = work / "front.tex"
            front.write_text(_latex_front(), encoding="utf-8")
            header = work / "header.tex"
            header.write_text(LATEX_HEADER, encoding="utf-8")
            target = out_dir / "circuitry-guidebook.pdf"
            cmd = [
                *common,
                "--to",
                "pdf",
                "--pdf-engine=xelatex",
                "--number-sections",
                "-H",
                str(header),
                "-B",
                str(front),
                "-V",
                "documentclass=book",
                "-V",
                "classoption=oneside",
                "-V",
                "geometry:margin=1in",
                "-V",
                "mainfont=DejaVu Serif",
                "-V",
                "sansfont=DejaVu Sans",
                "-V",
                "monofont=DejaVu Sans Mono",
                "-V",
                "fontsize=10pt",
                "-V",
                "colorlinks=true",
                "-V",
                "linkcolor=NavyBlue",
                "-V",
                "urlcolor=NavyBlue",
                "--highlight-style=tango",
                "-o",
                str(target),
            ]
            subprocess.run(cmd, check=True)
            print(f"wrote {target}")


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
    args = parser.parse_args()
    both = not (args.pdf or args.epub)
    build(args.out, pdf=args.pdf or both, epub=args.epub or both)


if __name__ == "__main__":
    main()
