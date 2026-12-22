#!/usr/bin/env python3
"""Builds osi's two design galleries from the frames in ``oscilloscope/design/frames/``.

``design/gallery-states.html`` gets every ``.mock`` frame there, ``design/gallery.html`` the pages: the
187x61 frames, which show every screen and state at one size. Only the frames' data and drawings are
replaced; the page around them (its styles, selectors and keys) stays as it is in the file.

    python oscilloscope/scripts/build_galleries.py           # write both
    python oscilloscope/scripts/build_galleries.py --check   # exit 1 when either is stale
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from collections.abc import Callable, Iterator
from html import escape
from pathlib import Path
from typing import NamedTuple

DESIGN = Path(__file__).resolve().parent.parent / "design"
FRAME_NAME = re.compile(r"(?P<screen>.+?)--(?P<state>.+?)--(?P<cols>\d+)x(?P<rows>\d+)")
PAGE_SIZE = "187x61"

THEMES = ("catppuccin-mocha", "gruvbox-dark", "solarized-light")
# The style tokens the frames use, with their colour in each of THEMES.
COLOURS = {
    "bg.base": ("1e1e2e", "282828", "fdf6e3"),
    "fg.default": ("cdd6f4", "ebdbb2", "657b83"),
    "fg.muted": ("a6adc8", "a89984", "93a1a1"),
    "fg.faint": ("7f849c", "928374", "93a1a1"),
    "fg.title": ("cdd6f4", "b8bb26", "586e75"),
    "fg.on-accent": ("1e1e2e", "282828", "002b36"),
    "accent.primary": ("89b4fa", "83a598", "268bd2"),
    "accent.secondary": ("cba6f7", "d3869b", "6c71c4"),
    "border.default": ("6c7086", "665c54", "93a1a1"),
    "border.focus": ("b4befe", "ebdbb2", "268bd2"),
    "selection.bg": ("3b3d4f", "665c54", "eee8d5"),
    "status.error": ("f38ba8", "fb4934", "dc322f"),
    "status.info": ("94e2d5", "8ec07c", "2aa198"),
    "status.success": ("a6e3a1", "b8bb26", "859900"),
    "status.warning": ("f9e2af", "fabd2f", "b58900"),
    "statusbar.bg": ("181825", "504945", "eee8d5"),
    "statusbar.fg": ("bac2de", "ebdbb2", "586e75"),
    "keyhint.key": ("89b4fa", "83a598", "268bd2"),
    "keyhint.desc": ("cdd6f4", "a89984", "93a1a1"),
}
SGR = {"bold": 1, "dim": 2, "italic": 3, "underline": 4, "inverse": 7}

# A cell's size and the window's margins, in pixels.
CELL_WIDTH, CELL_HEIGHT, BASELINE = 8.4, 18, 13
LEFT, TOP, BOTTOM = 14, 42, 12

# Block elements are rectangles (x, y, width, height in parts of a cell): glyphs leave seams between cells.
BLOCKS: dict[str, tuple[float, float, float, float]] = {
    "▀": (0, 0, 1, 0.5),
    "▐": (0.5, 0, 0.5, 1),
    "▔": (0, 0, 1, 1 / 8),
    "▕": (7 / 8, 0, 1 / 8, 1),
    **{glyph: (0, 1 - k / 8, 1, k / 8) for k, glyph in enumerate("▁▂▃▄▅▆▇█", 1)},
    **{glyph: (0, 0, k / 8, 1) for k, glyph in enumerate("▏▎▍▌▋▊▉", 1)},
}


class Style(NamedTuple):
    fg: str = "fg.default"
    bg: str = "bg.base"
    attrs: tuple[str, ...] = ()


class Cell(NamedTuple):
    glyph: str
    style: Style


class Frame(NamedTuple):
    file: str
    screen: str
    state: str
    cols: int
    rows: int
    title: str
    cells: list[list[Cell]]

    @property
    def size(self) -> str:
        return f"{self.cols}x{self.rows}"


def read_frame(path: Path) -> Frame:
    name = FRAME_NAME.fullmatch(path.stem)
    if name is None:
        raise ValueError(f"{path.name}: not <screen>--<state>--<cols>x<rows>")
    lines = path.read_text(encoding="utf-8").splitlines()
    head = [line for line in lines if line.startswith("#!")]
    title = next((line.partition("title:")[2].strip() for line in head if line.startswith("#! title:")), "")
    cols, rows = int(name["cols"]), int(name["rows"])
    body = lines[len(head) :]
    if len(body) > rows:
        raise ValueError(f"{path.name}: {len(body)} rows, more than {rows}")
    open_tags: list[str] = []
    cells = []
    for number, line in enumerate(body, 1):
        row = list(_read_row(line, open_tags, f"{path.name}: row {number}"))
        if len(row) > cols:
            raise ValueError(f"{path.name}: row {number} is {len(row)} cells wide, more than {cols}")
        cells.append(row + [Cell(" ", Style())] * (cols - len(row)))
    cells += [[Cell(" ", Style())] * cols for _ in range(rows - len(body))]
    return Frame(path.name, name["screen"], name["state"], cols, rows, title, cells)


def _read_row(line: str, open_tags: list[str], where: str) -> Iterator[Cell]:
    for literal, tag, glyph in re.findall(r"(\{\{|\}\})|\{([^{}]*)\}|(.)", line):
        if literal or glyph:
            yield Cell(literal[:1] or glyph, _style(open_tags, where))
        elif tag != "/":
            open_tags.append(tag)
        elif open_tags:
            open_tags.pop()
        else:
            raise ValueError(f"{where}: {{/}} closes nothing")


def _style(open_tags: list[str], where: str) -> Style:
    fg, bg, attrs = Style()
    for word in " ".join(open_tags).split():
        token = word.removeprefix("on:")
        if word in SGR:
            attrs = tuple(dict.fromkeys((*attrs, word)))
        elif token not in COLOURS:
            raise ValueError(f"{where}: no colour for {token!r}")
        elif word.startswith("on:"):
            bg = token
        else:
            fg = token
    return Style(fg, bg, attrs)


class Colours:
    """A frame's colours in order of first use: a drawing names one by its number, a theme fills it in."""

    def __init__(self) -> None:
        self.tokens: list[str] = []

    def number(self, token: str) -> int:
        if token not in self.tokens:
            self.tokens.append(token)
        return self.tokens.index(token)

    def filled(self, theme: str) -> str:
        return "".join(COLOURS[token][THEMES.index(theme)] for token in self.tokens)


def _px(value: float) -> str:
    return f"{value:.1f}".rstrip("0").rstrip(".")


def _runs(row: list[Cell], key: Callable[[Cell], object]) -> Iterator[tuple[int, int]]:
    """The stretches of neighbouring cells with one key, as (first, end); a cell whose key is None is in none."""
    first = 0
    for end in range(1, len(row) + 1):
        if end == len(row) or key(row[end]) != key(row[first]):
            if key(row[first]) is not None:
                yield first, end
            first = end


def _painted(style: Style) -> tuple[str, str]:
    return (style.bg, style.fg) if "inverse" in style.attrs else (style.fg, style.bg)


def _text_key(cell: Cell) -> object:
    if cell.glyph == " " or cell.glyph in BLOCKS:
        return None
    return _painted(cell.style)[0], frozenset(cell.style.attrs) & {"bold", "dim", "italic"}


def draw(frame: Frame, design: str, colours: Colours) -> str:
    width = round(LEFT * 2 + frame.cols * CELL_WIDTH)
    height = TOP + frame.rows * CELL_HEIGHT + BOTTOM

    def colour(token: str) -> str:
        return f"@{colours.number(token)}"

    def rect(x: float, y: float, w: float, h: float, token: str, more: str = "") -> str:
        size = f'width="{_px(w * CELL_WIDTH)}" height="{_px(h * CELL_HEIGHT)}"'
        at = f'x="{_px(LEFT + x * CELL_WIDTH)}" y="{_px(TOP + y * CELL_HEIGHT)}"'
        return f'<rect {at} {size} fill="{colour(token)}"{more}/>'

    svg = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="0 0 {width} {height}">',
        f'<rect width="{width}" height="{height}" rx="10" fill="{colour("bg.base")}"/>',
    ]
    svg += [f'<circle cx="{x}" cy="17" r="6" fill="{colour("border.default")}"/>' for x in (22, 42, 62)]
    title = escape(f"{design} / {frame.screen} / {frame.state} / {frame.size}", quote=False)
    svg.append(
        f'<text x="{_px(width / 2)}" y="21" fill="{colour("border.default")}" font-family="\'SF Pro Text\','
        f'Helvetica,sans-serif" font-size="12" text-anchor="middle">{title}</text>'
    )
    svg.append("<g font-family=\"'JetBrains Mono NL',Menlo,monospace\" font-size=\"14\" xml:space=\"preserve\">")
    for y, row in enumerate(frame.cells):
        for first, end in _runs(row, lambda cell: _painted(cell.style)[1]):
            svg.append(rect(first, y, end - first, 1, _painted(row[first].style)[1]))
        for x, cell in enumerate(row):
            if cell.glyph in BLOCKS:
                dx, dy, w, h = BLOCKS[cell.glyph]
                dim = ' fill-opacity="0.55"' if "dim" in cell.style.attrs else ""
                svg.append(rect(x + dx, y + dy, w, h, _painted(cell.style)[0], dim))
        baseline = TOP + y * CELL_HEIGHT + BASELINE
        for first, end in _runs(row, _text_key):
            style = row[first].style
            at = " ".join(_px(LEFT + x * CELL_WIDTH) for x in range(first, end))
            look = f' fill="{colour(_painted(style)[0])}"'
            look += ' font-weight="700"' if "bold" in style.attrs else ""
            look += ' font-style="italic"' if "italic" in style.attrs else ""
            look += ' fill-opacity="0.55"' if "dim" in style.attrs else ""
            glyphs = escape("".join(cell.glyph for cell in row[first:end]), quote=False)
            svg.append(f'<text x="{at}" y="{baseline}"{look}>{glyphs}</text>')
        for first, end in _runs(row, lambda cell: "underline" in cell.style.attrs or None):
            line = f'x1="{_px(LEFT + first * CELL_WIDTH)}" x2="{_px(LEFT + end * CELL_WIDTH)}"'
            stroke = colour(_painted(row[first].style)[0])
            svg.append(f'<line {line} y1="{baseline + 2}" y2="{baseline + 2}" stroke="{stroke}"/>')
    return "\n".join([*svg, "</g></svg>"]) + "\n"


def as_text(frame: Frame) -> str:
    rows = ("".join(cell.glyph for cell in row).rstrip() for row in frame.cells)
    return "\n".join(rows).rstrip("\n") + "\n"


def as_ansi(frame: Frame, colours: Colours) -> str:
    out = []
    for row in frame.cells:
        for first, end in _runs(row, lambda cell: cell.style):
            fg, bg, attrs = row[first].style
            codes = [f"38;2;\x01{colours.number(fg)}\x01", f"48;2;\x01{colours.number(bg)}\x01"]
            codes += [str(SGR[attr]) for attr in attrs]
            out.append(f"\x1b[0;{';'.join(codes)}m" + "".join(cell.glyph for cell in row[first:end]))
        out.append("\x1b[0m\n")
    return "".join(out)


def build(page: str, design: str, frames: list[Frame]) -> str:
    """`page` with `frames` in place of the frames it holds."""
    title = re.search(r"<title>(.*?)</title>", page)
    data_start = page.find('<script type="application/json" id="data">')
    script_start = page.find("\n<script>\n")
    if title is None or not 0 <= data_start < script_start:
        raise ValueError(f"{design}: not a gallery page")
    records, drawings, ansi = [], [], []
    for number, frame in enumerate(frames):
        colours = Colours()
        drawings.append(f'<template id="s{number}">{draw(frame, design, colours)}</template>\n')
        ansi.append(as_ansi(frame, colours))
        for theme in THEMES:
            key = {"d": design, "v": frame.screen, "s": frame.state, "z": frame.size, "t": theme}
            caption = {"title": frame.title, "src": frame.file}
            records.append({**key, "svg": number, "c": colours.filled(theme), "cap": caption})
    data = {
        "title": title[1],
        "frames": records,
        "order": {
            "d": [design],
            "v": sorted({frame.screen for frame in frames}),
            "s": sorted({frame.state for frame in frames}),
            "z": [f"{cols}x{rows}" for cols, rows in sorted({(frame.cols, frame.rows) for frame in frames})],
            "t": list(THEMES),
        },
        "ansi": ansi,
        "text": [as_text(frame) for frame in frames],
    }
    payload = json.dumps(data, ensure_ascii=False, separators=(",", ":")).replace("<", "\\u003c")
    block = f'<script type="application/json" id="data">{payload}</script>\n'
    return page[:data_start] + block + "".join(drawings) + page[script_start:]


def galleries(design_dir: Path = DESIGN) -> dict[Path, str]:
    """Each gallery's path and what it should hold."""
    frames = [read_frame(path) for path in sorted((design_dir / "frames").glob("*.mock"))]
    pages = [frame for frame in frames if frame.size == PAGE_SIZE]
    contents = {}
    for name, design, shown in (("gallery.html", "osi", pages), ("gallery-states.html", "frames", frames)):
        path = design_dir / name
        contents[path] = build(path.read_text(encoding="utf-8"), design, shown)
    return contents


def main() -> int:
    parser = argparse.ArgumentParser(description="Build osi's design galleries from design/frames/.")
    parser.add_argument("--check", action="store_true", help="write nothing; exit 1 when a gallery is stale")
    check = parser.parse_args().check
    stale = False
    for path, content in galleries().items():
        if path.read_text(encoding="utf-8") == content:
            continue
        stale = True
        if check:
            print(f"STALE: {path.name}: run python oscilloscope/scripts/build_galleries.py", file=sys.stderr)
        else:
            path.write_text(content, encoding="utf-8")
            print(f"wrote {path.name}")
    return 1 if check and stale else 0


if __name__ == "__main__":
    sys.exit(main())
