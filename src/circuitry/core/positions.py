"""Where everything in a YAML document is.

:func:`compose_with_positions` gives the document's tree with a start and an
end for every key, scalar, sequence and mapping, and :meth:`Document.text_map`
leads from a character of a scalar's text back to the file, past indentation,
folded lines and escapes. Both follow the rules that ``electricity-yaml``'s
``positions.rs`` and ``text_map.rs`` follow, so that both engines name the
same place (``electricity/scripts/generate_positions_corpus.py`` writes what
this module finds, and electricity's tests compare):

* a node starts at its own first character, after its anchor and tag;
* a plain or block scalar and a block collection end at their last character
  that isn't white space; a block scalar starts at its ``|`` or ``>``;
* a flow collection and a quoted scalar include their closing sign;
* a value left out (``key:``) is an empty place right after the ``:``, ``-``,
  anchor or tag before it;
* an alias (``*name``) covers the place where it is used.

PyYAML's own marks are used only for the end of a plain or block scalar: the
end it gives a block mapping is the start of whatever comes next.
"""

from __future__ import annotations

import bisect
import json
import re
from dataclasses import dataclass, field
from typing import Any, Literal

import yaml  # type: ignore[import-untyped]

from .yaml_load import yaml_events

__all__ = [
    "Document",
    "Node",
    "Position",
    "Span",
    "TextMap",
    "compose_json_with_positions",
    "compose_with_positions",
]

Style = Literal["plain", "'", '"', "|", ">"]

_BLANK = " \t\n"
_SURROGATE_PAIR = re.compile(r"\\u[dD][89abAB]..\\u[dD][c-fC-F]..")
_WORD_END = re.compile(r"[ \t\n,\[\]{}]")


@dataclass(frozen=True)
class Position:
    """``line`` and ``column`` count from 0, ``column`` in characters (a
    leading byte-order mark not counted); ``offset`` is in bytes of the file
    as it is, ``\\r\\n`` included."""

    line: int
    column: int
    offset: int


@dataclass(frozen=True)
class Span:
    """From ``start`` up to, not including, ``end``."""

    start: Position
    end: Position


@dataclass
class Node:
    """``start`` and ``end`` are characters of :attr:`Document.text`."""

    kind: Literal["scalar", "sequence", "mapping", "alias"]
    start: int
    end: int
    #: A scalar's own text, or an alias's name.
    text: str = ""
    style: Style = "plain"
    items: list[Node] = field(default_factory=list)
    pairs: list[tuple[Node, Node]] = field(default_factory=list)
    #: What an alias stands for; ``None`` when that is still being read.
    target: Node | None = None

    @property
    def resolved(self) -> Node:
        return self.target if self.target is not None else self

    @property
    def is_merge_key(self) -> bool:
        return self.kind == "scalar" and self.style == "plain" and self.text == "<<"


class TextMap:
    """From a scalar's text back to the document's: runs of ``(start in the
    scalar's text, its length, start in the document, its length)``."""

    def __init__(self, runs: list[tuple[int, int, int, int]], empty: int) -> None:
        self._runs = runs
        self._starts = [run[0] for run in runs]
        self._empty = empty

    def source(self, start: int, end: int) -> tuple[int, int]:
        """The characters of the document that ``start:end`` was read from."""
        first = self._start_of(start)
        after = bisect.bisect_left(self._starts, end)
        if end <= start or after == 0:
            return first, first
        text, length, source, source_length = self._runs[after - 1]
        if text + length <= end or length != source_length:
            last = source + source_length
        else:
            last = source + (end - text)
        return first, max(first, last)

    def _start_of(self, offset: int) -> int:
        after = bisect.bisect_right(self._starts, offset)
        if after == 0:
            return self._runs[0][2] if self._runs else self._empty
        text, length, source, source_length = self._runs[after - 1]
        if text + length <= offset:
            return source + source_length
        return source + (offset - text) if length == source_length else source


class Document:
    """A composed document: ``root`` is ``None`` for an empty text."""

    def __init__(self, given: str) -> None:
        self._mark = 3 if given.startswith("\ufeff") else 0
        body = given.removeprefix("\ufeff")
        #: The text both engines read: each line break as one ``\\n``.
        self.text = body.replace("\r\n", "\n").replace("\r", "\n")
        self.root: Node | None = None
        self._lines = [0]
        #: The byte of the file each line starts at.
        self._bytes = [self._mark]
        for line in re.findall(r"[^\r\n]*(?:\r\n|\r|\n)", body):
            broken = 2 if line.endswith("\r\n") else 1
            self._lines.append(self._lines[-1] + len(line) - broken + 1)
            self._bytes.append(self._bytes[-1] + len(line.encode("utf-8", "surrogatepass")))

    def position(self, offset: int) -> Position:
        line = bisect.bisect_right(self._lines, offset) - 1
        start = self._lines[line]
        before = self.text[start:offset].encode("utf-8", "surrogatepass")
        return Position(line, offset - start, self._bytes[line] + len(before))

    def position_of_mark(self, line: int, column: int) -> Position:
        """Where a parser stopped, by its own count of lines and characters."""
        start = self._lines[min(line, len(self._lines) - 1)]
        return self.position(min(start + column, len(self.text)))

    def span_of(self, start: int, end: int) -> Span:
        return Span(self.position(start), self.position(end))

    def span(self, node: Node) -> Span:
        return self.span_of(node.start, node.end)

    def text_map(self, node: Node) -> TextMap:
        """Where each character of the scalar *node*'s text is written."""
        return _align(self.text, node)


def compose_with_positions(given: str) -> Document:
    """*given* with the place of every node. Raises what PyYAML raises for a
    text that doesn't parse."""
    document = Document(given)
    _Reader(document, document.text).read()
    return document


def compose_json_with_positions(given: str) -> Document:
    """:func:`compose_with_positions` for a text that ``json`` reads: the same
    tree, but what a string says is read by JSON's rules."""
    document = Document(given)
    _Reader(document, _json_as_yaml(document.text), is_json=True).read()
    return document


#: What a JSON text may hold and a YAML text may not: half of a surrogate pair
#: (``\\ud83d``), a tab after a colon, a character that doesn't print.
_NOT_YAML = re.compile(
    r"\\u[dD][89a-fA-F][0-9a-fA-F]{2}|\\.|[^\n\x20-\x7e\x85\xa0-\ud7ff\ue000-\ufffd\U00010000-\U0010ffff]",
    re.DOTALL,
)


def _json_as_yaml(text: str) -> str:
    """*text* with a stand-in of the same length for each of those."""

    def stand_in(match: re.Match[str]) -> str:
        found = match[0]
        if found[0] == "\\":
            return "\\ufffd" if len(found) == 6 else found
        return " " if found == "\t" else "?"

    return _NOT_YAML.sub(stand_in, text)


def _skip_blank(text: str, at: int) -> int:
    """Past white space, line breaks and comments."""
    while at < len(text):
        if text[at] in _BLANK:
            at += 1
        elif text[at] == "#" and (at == 0 or text[at - 1] in _BLANK):
            end = text.find("\n", at)
            at = len(text) if end < 0 else end
        else:
            break
    return at


def _word_end(text: str, at: int) -> int:
    match = _WORD_END.search(text, at)
    return match.start() if match else len(text)


def _quote_end(text: str, start: int) -> int:
    quote = text[start]
    at = start + 1
    while at < len(text):
        if text[at] == quote:
            if quote == '"' or text[at + 1 : at + 2] != quote:
                return at + 1
            at += 1
        elif text[at] == "\\" and quote == '"':
            at += 1
        at += 1
    return len(text)


class _Reader:
    def __init__(self, document: Document, text: str, *, is_json: bool = False) -> None:
        self.document = document
        self.text = text
        self.is_json = is_json
        self.cursor = 0
        self.anchors: dict[str, Node] = {}

    def read(self) -> None:
        self.events = yaml_events(self.text)
        for event in self.events:
            if isinstance(event, yaml.DocumentStartEvent):
                if event.explicit:
                    self.cursor = event.end_mark.index
                self.document.root = self.node(next(self.events), "")
                break

    def start(self, signs: str, has_properties: bool) -> tuple[int, int]:
        """``(before, start)``: the end of the signs, anchor and tag before a
        node, where one that was left out is, and its own first character."""
        text = self.text
        before = self.cursor
        start = _skip_blank(text, before)
        for sign in signs:
            # `? key`; a plain key may start with a `?` of its own.
            if text[start : start + 1] == sign and (
                sign != "?" or text[start + 1 : start + 2] in ("", " ", "\t", "\n")
            ):
                before = start + 1
                start = _skip_blank(text, before)
        while has_properties and text[start : start + 1] in ("&", "!"):
            if text.startswith("!<", start):
                end = text.find(">", start)
                before = len(text) if end < 0 else end + 1
            else:
                before = _word_end(text, start + 1)
            start = _skip_blank(text, before)
        return before, start

    def node(self, event: Any, signs: str) -> Node:
        anchor = None if isinstance(event, yaml.AliasEvent) else event.anchor
        has_properties = anchor is not None or getattr(event, "tag", None) is not None
        before, start = self.start(signs, has_properties)
        text = self.text
        if isinstance(event, yaml.AliasEvent):
            node = Node("alias", start, _word_end(text, start + 1), text=event.anchor)
            node.target = self.anchors.get(event.anchor)
        elif isinstance(event, yaml.ScalarEvent):
            node = self.scalar(event, before, start)
        else:
            sequence = isinstance(event, yaml.SequenceStartEvent)
            node = Node("sequence" if sequence else "mapping", start, start)
            # `[a: b]` holds a flow mapping without signs of its own.
            flow = event.flow_style and text[start : start + 1] in ("{", "[")
            self.cursor = start + 1 if flow else start
            if sequence:
                for item in self.children(yaml.SequenceEndEvent):
                    node.items.append(self.node(item, "," if flow else "-"))
            else:
                for key in self.children(yaml.MappingEndEvent):
                    key_node = self.node(key, ",?" if flow else "?")
                    node.pairs.append((key_node, self.node(next(self.events), ":")))
            if flow:
                at = _skip_blank(text, self.cursor)
                if text[at : at + 1] == ",":
                    at = _skip_blank(text, at + 1)
                self.cursor = min(at + 1, len(text))
            node.end = max(self.cursor, start)
        self.cursor = node.end
        if anchor is not None:
            self.anchors[anchor] = node
        return node

    def children(self, end: type) -> Any:
        for event in self.events:
            if isinstance(event, end):
                return
            yield event

    def scalar(self, event: Any, before: int, start: int) -> Node:
        text = self.text
        style: Style = event.style if event.style in ("'", '"', "|", ">") else "plain"
        value = event.value
        if style in ("'", '"'):
            end = _quote_end(text, start)
            if self.is_json:
                value = json.loads(self.document.text[start:end])
        elif style == "plain" and event.value == "":
            start = end = before
        else:
            end = max(event.end_mark.index, start)
            if style != "plain":
                header = text.find("\n", start)
                header = len(text) if header < 0 else header
                end = max(end, header) if event.value.strip("\n") else header
            end = start + len(text[start:end].rstrip(_BLANK))
        return Node("scalar", start, end, text=value, style=style)


class _Runs:
    def __init__(self, limit: int) -> None:
        self.runs: list[tuple[int, int, int, int]] = []
        self.text = 0
        self.limit = limit

    def push(self, length: int, start: int, end: int) -> None:
        text = self.text
        self.text = min(text + length, self.limit)
        length = self.text - text
        if not length:
            return
        if self.runs:
            first, taken, source, source_length = self.runs[-1]
            if source + source_length == start and taken == source_length and length == end - start:
                self.runs[-1] = (first, taken + length, source, source_length + length)
                return
        self.runs.append((text, length, start, end - start))


def _align(source: str, node: Node) -> TextMap:
    out = _Runs(len(node.text))
    if node.style in ("|", ">"):
        _align_block(source, node, out)
        return TextMap(out.runs, node.end)
    start, end = node.start, node.end
    if node.style != "plain":
        start, end = start + 1, max(end - 1, start + 1)
    _align_flow(source, start, end, node.style, out)
    return TextMap(out.runs, start)


def _align_flow(source: str, start: int, end: int, style: Style, out: _Runs) -> None:
    at = start
    while at < end:
        char = source[at]
        if char == "'" and style == "'":
            out.push(1, at, at + 2)
            at += 2
        elif char == "\\" and style == '"' and source[at + 1 : at + 2] != "\n":
            length = {"x": 4, "u": 6, "U": 10}.get(source[at + 1 : at + 2], 2)
            if _SURROGATE_PAIR.match(source, at, end):  # JSON's, for one character.
                length = 12
            out.push(1, at, min(at + length, end))
            at += length
        elif char in _BLANK or (char == "\\" and style == '"'):
            stop = at + 1 if char == "\\" else at
            while stop < end and source[stop] in _BLANK:
                stop += 1
            breaks = source.count("\n", at, stop)
            if char == "\\":
                out.push(breaks - 1, at, stop)
            else:
                out.push(stop - at if not breaks else max(breaks - 1, 1), at, stop)
            at = stop
        else:
            match = re.compile(r"['\\ \t\n]").search(source, at + 1, end)
            stop = match.start() if match else end
            out.push(stop - at, at, stop)
            at = stop


def _align_block(source: str, node: Node, out: _Runs) -> None:
    header = source.find("\n", node.start, node.end)
    if header < 0:
        return
    lines: list[tuple[int, int]] = []
    at = header + 1
    while at <= len(source):
        end = source.find("\n", at)
        end = len(source) if end < 0 else end
        if at >= node.end and source[at:end].strip(" "):
            break
        lines.append((at, end))
        at = end + 1

    def leading(line: str) -> int:
        return len(line) - len(line.lstrip(" "))

    written = next((source[a:b] for a, b in lines if source[a:b].strip(" \t")), None)
    read = next((line for line in node.text.split("\n") if line.strip(" \t")), None)
    if written is None or read is None:
        return
    indent = max(leading(written) - leading(read), 0)
    lines = [(a + min(leading(source[a:b]), indent), b) for a, b in lines]
    for index, (start, end) in enumerate(lines):
        if out.text >= len(node.text):
            break
        out.push(end - start, start, end)
        following = next(((a, b) for a, b in lines[index + 1 :] if b > a), None)
        folds = (
            node.style == ">"
            and end > start
            and source[start] not in " \t"
            and following is not None
            and source[following[0]] not in " \t"
        )
        # A fold before blank lines is dropped, and each of those is a line
        # break; before a line of text it is a space.
        if not folds or lines[index + 1][1] > lines[index + 1][0]:
            out.push(1, end, min(end + 1, len(source)))
