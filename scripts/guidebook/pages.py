"""From pandoc's reading of the book to its pages: what LaTeX needs to know that the Markdown doesn't say.

`for_pages` changes the document between `pandoc --to json` and `pandoc --from json --to latex`:
code in the text can break behind `/`, `_` and the like without a hyphen, every block of code gets
the same rule beside it, tables get columns as wide as their content asks for, and the marks of the
index become `\\ix{n}`. For print, a link becomes what a reader of paper can use.
"""

from __future__ import annotations

import re
from collections.abc import Callable
from pathlib import Path
from typing import Any

from guidebook.index import split_marks

Node = dict[str, Any]
Change = Callable[[Node], "list[Node] | None"]

#: The width of a line of text in points, and of the space between two columns of a table.
TEXT_WIDTH, COLUMN_SPACE = 394.0, 10.0
#: The sizes of a table's text and code in points.
TABLE_TEXT, TABLE_CODE = 9.0, 8.0
#: How much of a table's width the first column may take to stay on one line.
FIRST_COLUMN = 0.36

_ESCAPES = {
    "\\": r"\textbackslash{}",
    "{": r"\{",
    "}": r"\}",
    "$": r"\$",
    "&": r"\&",
    "#": r"\#",
    "%": r"\%",
    "_": r"\_",
    "^": r"\textasciicircum{}",
    "~": r"\textasciitilde{}",
    "'": r"\textquotesingle{}",
    "`": r"\textasciigrave{}",
    '"': r"\textquotedbl{}",
    "-": "-{}",
    "<": r"\textless{}",
    ">": r"\textgreater{}",
}
_ESCAPED = re.compile("[" + re.escape("".join(_ESCAPES)) + "]")


def latex_text(text: str) -> str:
    """*text* for LaTeX, with its quotation marks and dashes as they are."""
    plain = {**_ESCAPES, "'": "’", '"': "”", "-": "-"}
    return _ESCAPED.sub(lambda match: plain[match[0]], text)


def latex_code(code: str) -> str:
    """*code* for the text of a page. A long piece may break behind a sign, never inside a word."""
    out: list[str] = []
    for i, char in enumerate(code):
        out.append(_ESCAPES.get(char, char))
        rest = len(code) - i - 1
        if len(code) > 12 and char in "/_.=,:-" and i >= 3 and rest >= 3 and code[i + 1] not in "/_.=,:-":
            out.append(r"\codebreak{}")
    return r"\code{" + "".join(out) + "}"


def _latex(raw: str) -> Node:
    return {"t": "RawInline", "c": ["latex", raw]}


def _raw(raw: str) -> Node:
    return {"t": "RawBlock", "c": ["latex", raw]}


def _change(node: Any, change: Change) -> Any:
    """*node* with every element for which *change* has something put in its place."""
    if isinstance(node, list):
        out: list[Any] = []
        for item in node:
            instead = change(item) if isinstance(item, dict) and "t" in item else None
            if instead is None:
                out.append(_change(item, change))
            else:
                out += instead
        return out
    if isinstance(node, dict):
        return {key: _change(value, change) for key, value in node.items()}
    return node


def plain(inlines: Any) -> str:
    """The text of *inlines*, with code between backticks."""
    out: list[str] = []

    def add(node: Any) -> None:
        if isinstance(node, list):
            for item in node:
                add(item)
        elif isinstance(node, dict):
            kind = node.get("t")
            if kind == "Str":
                out.append(node["c"])
            elif kind == "Code":
                out.append(f"`{node['c'][1]}`")
            elif kind in ("Space", "SoftBreak", "LineBreak"):
                out.append(" ")
            else:
                add(node.get("c"))

    add(inlines)
    return "".join(out)


# --- links on paper -------------------------------------------------------------------------------

SAYS_ITS_PLACE = re.compile(r"\b(chapter|part|page) \w+$|^appendix", re.IGNORECASE)


def _on_paper(blocks: list[Node], repository: str) -> list[Node]:
    """*blocks* with each link as its text and where to find the rest: the page,
    the file of the *repository* (once in a section), or the address."""
    named: set[str] = set()

    def change(node: Node) -> list[Node] | None:
        if node["t"] == "Header":
            named.clear()
            return None
        if node["t"] != "Link":
            return None
        _, inlines, (url, _title) = node["c"]
        text = plain(inlines).replace("`", "")
        inside = _change(inlines, change)
        if url.startswith("#"):
            if SAYS_ITS_PLACE.search(text):
                return inside
            return [*inside, _latex(rf" (page~\pageref{{{url[1:]}}})")]
        if url.startswith(repository):
            target = url.removeprefix(repository).partition("#")[0].rstrip("/")
        else:
            target = re.sub(r"^https?://", "", url).rstrip("/")
        if target in named or target.endswith(re.sub(r"^https?://", "", text).rstrip("/")):
            return inside
        named.add(target)
        return [*inside, _latex(" (" + latex_code(target) + ")")]

    return _change(blocks, change)


# --- tables ---------------------------------------------------------------------------------------

_NARROW, _WIDE = re.compile(r"[iljtfrI.,:;|!()\[\]' ]"), re.compile(r"[mwMW—A-HJ-Z]")


def width(cell: str) -> float:
    """About how wide the text of a table's *cell* is, in points. Code stands between backticks."""
    total = 0.0
    for i, piece in enumerate(cell.split("`")):
        if i % 2:
            total += 0.602 * TABLE_CODE * len(piece)
        else:
            narrow, wide = len(_NARROW.findall(piece)), len(_WIDE.findall(piece))
            total += TABLE_TEXT * (0.3 * narrow + 0.78 * wide + 0.53 * (len(piece) - narrow - wide))
    return total


def _longest_word(cell: str) -> float:
    words = re.findall(r"(?:`[^`]*`|[^\s`])+", cell)
    pieces = (re.sub(r"(?<=[/_.=,:-])(?=\w{3})", "` `", w) if len(w) > 24 else w for w in words)
    return max((width(piece) for word in pieces for piece in word.split("` `")), default=0.0)


def column_widths(rows: list[list[str]]) -> list[float] | None:
    """How wide each column of the table *rows* gets, or `None` if every cell fits into one line.

    The first column says what a row is about, so it isn't wrapped unless it
    would take more than a third of the page. The others share what is left."""
    columns = list(zip(*rows, strict=True))
    room = TEXT_WIDTH - COLUMN_SPACE * (len(columns) - 1)
    natural = [max(map(width, column)) * 1.03 + 1 for column in columns]
    if sum(natural) <= room:
        return None
    least = [max(map(_longest_word, column)) * 1.03 + 1 for column in columns]
    natural[0] = least[0] = max(least[0], min(natural[0], room * FIRST_COLUMN))
    # The widest cells give way first, all to the same limit.
    low, high = 0.0, room
    for _ in range(40):
        limit = (low + high) / 2
        shares = [max(small, min(full, limit)) for small, full in zip(least, natural, strict=True)]
        low, high = (limit, high) if sum(shares) <= room else (low, limit)
    shares = [max(small, min(full, low)) for small, full in zip(least, natural, strict=True)]
    return [share + max(0.0, room - sum(shares)) * share / sum(shares) for share in shares]


def _size_columns(table: Node) -> bool:
    """Gives the columns of *table* their widths. Says whether some of its cells take several lines."""
    _, _, columns, head, bodies, foot = table["c"]
    rows = [*head[1], *(row for body in bodies for row in [*body[2], *body[3]]), *foot[1]]
    widths = column_widths([[plain(cell[4]) for cell in row[1]] for row in rows])
    for i, column in enumerate(columns):
        column[1] = {"t": "ColWidthDefault"} if widths is None else {"t": "ColWidth", "c": widths[i] / sum(widths)}
    return widths is not None


# --- everything -----------------------------------------------------------------------------------


def with_marks(document: Node, mark: Callable[[int], Node]) -> Node:
    """*document* with *mark* of its number in the place of each mark of the index."""

    def change(node: Node) -> list[Node] | None:
        if node["t"] == "Str":
            pieces = split_marks(node["c"])
            return [mark(p) if isinstance(p, int) else {"t": "Str", "c": p} for p in pieces]
        if node["t"] == "Code":
            pieces = split_marks(node["c"][1])
            code = "".join(p for p in pieces if isinstance(p, str))
            return [*(mark(p) for p in pieces if isinstance(p, int)), {"t": "Code", "c": [node["c"][0], code]}]
        return None

    return {**document, "blocks": _change(document["blocks"], change)}


def for_pages(
    document: Node, hidden: list[str], *, pictures: Callable[[str], str], repository: str, paper: bool
) -> Node:
    """*document* as LaTeX should get it. What pandoc can't highlight goes into
    *hidden*, for `show_hidden`. *pictures* says which file stands for a picture; *paper* is for the
    edition that has no links."""

    def change(node: Node) -> list[Node] | None:
        kind = node["t"]
        if kind == "Header":  # its code goes into the contents and the running heads as well
            return [node]
        if kind == "Code":
            return [_latex(latex_code(node["c"][1]))]
        if kind == "CodeBlock":
            (name, classes, more), code = node["c"]
            language = classes[0] if classes else "default"
            block = {"t": "CodeBlock", "c": [[name, [language], more], _hide(code, language, hidden)]}
            if language in ("yaml", "json", "default"):
                return [block]
            # What pandoc calls a function is a key there, and `cd` or `sh` here.
            return [_raw(r"\begingroup\nokeys"), block, _raw(r"\endgroup")]
        if kind == "Table":
            wrapped = _size_columns(node)
            table = {"t": "Table", "c": _change(node["c"], change)}
            return [_raw(r"\begingroup\wrappedrows"), table, _raw(r"\endgroup")] if wrapped else [table]
        if kind == "Image":
            (name, classes, more), caption, (target, title) = node["c"]
            if target.endswith(".png"):  # as large as 300 dots per inch allow
                dots = int.from_bytes(Path(target).read_bytes()[16:20], "big")
                more = [*more, ["width", f"{dots / 300:.3f}in"]]
            return [{"t": "Image", "c": [[name, classes, more], _change(caption, change), [pictures(target), title]]}]
        return None

    document = with_marks(document, lambda number: _latex(rf"\ix{{{number}}}"))
    blocks = document["blocks"]
    if paper:
        blocks = _on_paper(blocks, repository)
    return {**document, "blocks": _change(blocks, change)}


# --- code -----------------------------------------------------------------------------------------

_TAG = re.compile(r"\{\{\{.*?\}\}\}|\{\{.*?\}\}")
_BLOCK_TEXT = re.compile(r"^( *)(?:- )?[^#\n]*[:\-] [|>][-+]?$")
#: The first of the characters that stand for hidden pieces, in Unicode's second private use area.
_FIRST_HIDDEN = 0xF0000


def _hide(code: str, language: str, hidden: list[str]) -> str:
    """*code* with one character for each piece that pandoc would highlight wrong; the pieces go into *hidden*.

    These are the `{{...}}`, which it reads as a mapping in a mapping, or from
    `{{#` on as a comment, and in YAML the lines of a text after `|` or `>`,
    where it takes "Issue:" for a key."""

    def hide(match: re.Match[str]) -> str:
        hidden.append(match[0])
        return chr(_FIRST_HIDDEN + len(hidden) - 1)

    if language != "yaml":
        return _TAG.sub(hide, code)
    lines: list[str] = []
    text_in: int | None = None  # how far the key is indented whose text these lines are
    for line in code.split("\n"):
        indent = len(line) - len(line.lstrip())
        if text_in is not None and line.strip() and indent <= text_in:
            text_in = None
        if text_in is not None:
            lines.append(re.sub(r"\S.*", hide, line, count=1))
            continue
        lines.append(_TAG.sub(hide, line))
        if match := _BLOCK_TEXT.match(line):
            text_in = len(match[1])
    return "\n".join(lines)


def show_hidden(latex: str, hidden: list[str]) -> str:
    """*latex* with the pieces that `for_pages` has *hidden* from pandoc, each `{{...}}` as a `\\TagTok`."""

    def escaped(text: str) -> str:
        return _ESCAPED.sub(lambda char: _ESCAPES[char[0]], text)

    def show(match: re.Match[str]) -> str:
        out: list[str] = []
        start = 0
        text = hidden[ord(match[0]) - _FIRST_HIDDEN]
        for tag in _TAG.finditer(text):
            out += [escaped(text[start : tag.start()]), r"\TagTok{", escaped(tag[0]), "}"]
            start = tag.end()
        return "".join([*out, escaped(text[start:])])

    return re.sub(f"[{chr(_FIRST_HIDDEN)}-\U000ffffd]", show, latex)
