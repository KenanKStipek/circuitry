"""The guidebook's index: `docs/guidebook/index-entries.yml`, its marks in the chapters, and its pages.

An entry of the file has a `term`, with code between backticks, and where to look:

    - term: "`retries`"
      at:                      # the place that explains it comes first
        - [06-errors, "Some errors pass."]
        - [17-resuming, "A step is done if"]
      sub:                     # the same again, one level down
        - term: of steps that change something
          at: [[06-errors, "Be careful with steps"]]
      also: [errors]           # "see also"; `see: [...]` stands in the place of all this

A place is a chapter and a short piece of its text. The build puts a mark in
front of that piece, one character that no text uses, so the chapters stay as
they are and a mark never moves a word. The piece has to be there once, outside
of headings and code blocks.
"""

from __future__ import annotations

import re
from collections.abc import Callable, Iterator, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import yaml

#: The mark of place number n is the character after this many: Unicode's private use area.
FIRST_MARK = 0xE000
MARK = re.compile("[\ue000-\uf8ff]")

FENCE = re.compile(r"^ {0,3}(`{3,}|~{3,})(.*)$")
CODE = re.compile(r"`([^`]+)`")
#: What stands under "Signs" and not under a letter: `{{...}}`, `&lt;`, and `--` alone.
SIGN = re.compile(r"\{\{|&|\W+(\s|$)")


@dataclass(frozen=True)
class Place:
    number: int
    chapter: str
    text: str


@dataclass(frozen=True)
class Entry:
    term: str
    places: tuple[Place, ...] = ()
    sub: tuple[Entry, ...] = ()
    see: tuple[str, ...] = ()
    also: tuple[str, ...] = ()


def load(path: Path) -> list[Entry]:
    """The entries of the file *path*, sorted as people look things up."""
    count = 0

    def entry(raw: dict[str, Any]) -> Entry:
        nonlocal count
        unknown = raw.keys() - {"term", "at", "sub", "see", "also"}
        if unknown:
            raise ValueError(f"{path.name}: {raw.get('term')}: unknown {sorted(unknown)}")
        places = []
        for chapter, text in raw.get("at", []):
            places.append(Place(count, chapter, text))
            count += 1
        return Entry(
            raw["term"],
            tuple(places),
            tuple(sorted(map(entry, raw.get("sub", [])), key=sort_key)),
            tuple(raw.get("see", [])),
            tuple(raw.get("also", [])),
        )

    entries = [entry(raw) for raw in yaml.safe_load(path.read_text(encoding="utf-8"))]
    return sorted(entries, key=sort_key)


def sort_key(entry: Entry) -> tuple[int, str, str]:
    """`--resume` stands under r, a message under its first word, `{{...}}` first of all."""
    plain = entry.term.replace("`", "").strip('"').lower()
    if SIGN.match(plain):
        return 0, plain, entry.term
    return 1, re.sub(r"^\W+|_|'|(?<=\w)-(?=\w)", "", plain).replace('"', ""), entry.term


def letter(entry: Entry) -> str:
    """The heading in the index under which *entry* stands."""
    signs, plain, _ = sort_key(entry)
    return plain[0].upper() if signs else "Signs"


def walk(entries: Sequence[Entry]) -> Iterator[Entry]:
    for entry in entries:
        yield entry
        yield from entry.sub


def places_by_chapter(entries: Sequence[Entry]) -> dict[str, list[Place]]:
    found: dict[str, list[Place]] = {}
    for entry in walk(entries):
        for place in entry.places:
            found.setdefault(place.chapter, []).append(place)
    return found


def _running_text(md: str) -> str:
    """*md* with its headings and code blocks blanked out, at the same length."""
    out: list[str] = []
    fence = ""
    for line in md.splitlines(keepends=True):
        marker = FENCE.match(line.rstrip("\r\n"))
        blank = bool(fence) or marker is not None or line.startswith("#")
        if fence and marker and marker[1].startswith(fence) and not marker[2].strip():
            fence = ""
        elif not fence and marker:
            fence = marker[1]
        out.append("\0" * (len(line) - 1) + "\n" if blank else line)
    return "".join(out)


def problems(entries: Sequence[Entry], chapters: dict[str, str]) -> list[str]:
    """What is wrong with *entries*, given the text of each of the *chapters*."""
    found: list[str] = []
    terms = {entry.term for entry in entries}
    if len(terms) < len(entries):
        found += [f"{t}: twice in the index" for t in terms if sum(e.term == t for e in entries) > 1]
    for entry in walk(entries):
        if entry.see and (entry.places or entry.sub or entry.also):
            found.append(f"{entry.term}: has a `see` and more")
        if not (entry.see or entry.places or entry.sub):
            found.append(f"{entry.term}: leads nowhere")
        found += [f"{entry.term}: no entry {other}" for other in (*entry.see, *entry.also) if other not in terms]
    for chapter, places in places_by_chapter(entries).items():
        if chapter not in chapters:
            found.append(f"{chapter}: no such chapter")
            continue
        text = _running_text(chapters[chapter])
        for place in places:
            times = text.count(place.text)
            if times != 1:
                found.append(f"{chapter}: {times} times in its text: {place.text}")
    return found


def mark(md: str, places: Sequence[Place]) -> str:
    """The chapter *md* with a mark in front of each of its *places*."""
    text = _running_text(md)
    at = sorted(((text.index(place.text), place.number) for place in places), reverse=True)
    for offset, number in at:
        md = md[:offset] + chr(FIRST_MARK + number) + md[offset:]
    return md


def split_marks(text: str) -> list[str | int]:
    """*text* as its pieces and the numbers of the marks between them."""
    out: list[str | int] = []
    start = 0
    for match in MARK.finditer(text):
        out += [text[start : match.start()], ord(match[0]) - FIRST_MARK]
        start = match.end()
    return [piece for piece in [*out, text[start:]] if piece != ""]


Write = Callable[[str], str]


def _lines(
    entry: Entry, term: Write, numbers: Callable[[Sequence[Place]], str], see: Callable[[str, Sequence[str]], str]
) -> str:
    line = term(entry.term)
    if entry.places:
        line += ", " + numbers(entry.places)
    if entry.see:
        line += ", " + see("see", entry.see)
    if entry.also:
        line += ". " + see("see also", entry.also)
    return line


def _quoted(text: str) -> str:
    return re.sub(r'"([^"]*)"', "“\\1”", text)


def to_markdown(entries: Sequence[Entry], label: dict[str, str]) -> str:
    """The index of the EPUB, which has no pages: each number is the chapter's, and leads to the place."""

    def numbers(places: Sequence[Place]) -> str:
        first: dict[str, Place] = {}
        for place in places:
            first.setdefault(label[place.chapter], place)
        links = [
            f"[**{name}**](#ix{place.number})" if place is places[0] and len(first) > 1 else f"[{name}](#ix{place.number})"
            for name, place in sorted(first.items(), key=lambda item: list(label.values()).index(item[0]))
        ]
        return ", ".join(links)

    def see(word: str, others: Sequence[str]) -> str:
        return f"*{word[0].upper() + word[1:] if word == 'see also' else word}* " + "; ".join(map(_quoted, others))

    out: list[str] = []
    heading = ""
    for entry in entries:
        if letter(entry) != heading:
            heading = letter(entry)
            out.append(f"\n### {heading} {{- .unlisted}}\n\n")
        out.append(f"- {_lines(entry, _quoted, numbers, see)}\n")
        out += [f"    - {_lines(sub, _quoted, numbers, see)}\n" for sub in entry.sub]
    return "".join(out)


def _page_key(page: str) -> tuple[int, int]:
    if page.isdigit():
        return 1, int(page)
    value = {"i": 1, "v": 5, "x": 10, "l": 50}
    digits = [value[letter] for letter in page]
    return 0, sum(-d if d < max(digits[i:]) else d for i, d in enumerate(digits))


def to_latex(entries: Sequence[Entry], pages: dict[int, str], text: Write, code: Write) -> str:
    """The index of a PDF whose marks are on *pages*. *text* and *code* write a piece for LaTeX."""

    def term(raw: str) -> str:
        pieces = CODE.split(_quoted(raw))
        return "".join(code(piece) if i % 2 else text(piece) for i, piece in enumerate(pieces))

    def numbers(places: Sequence[Place]) -> str:
        first: dict[str, Place] = {}
        for place in places:
            first.setdefault(pages.get(place.number, "0"), place)
        written = []
        for page, place in sorted(first.items(), key=lambda item: _page_key(item[0])):
            macro = "ixmain" if place is places[0] and len(first) > 1 else "ixpage"
            written.append(f"\\{macro}{{{place.number}}}{{{page}}}")
        return ", ".join(written)

    def see(word: str, others: Sequence[str]) -> str:
        word = "See also" if word == "see also" else word
        return f"\\emph{{{word}}} " + "; ".join(map(term, others))

    out: list[str] = []
    heading = ""
    for entry in entries:
        if letter(entry) != heading:
            heading = letter(entry)
            out.append(f"\\ixletter{{{heading}}}\n")
        out.append(f"\\ixentry{{{_lines(entry, term, numbers, see)}}}\n")
        out += [f"\\ixsub{{{_lines(sub, term, numbers, see)}}}\n" for sub in entry.sub]
    return "".join(out)
