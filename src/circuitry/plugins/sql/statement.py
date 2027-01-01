"""Reads the text of a statement: where a value stands in it, whether it is one
statement, and what it begins with. Nothing here puts a value into the text.

A value is written ``%(name)s`` for every kind of database. :func:`read` finds
these names, past the texts, the quoted names and the comments of the
:class:`Dialect`, and :meth:`Statement.text` writes each as the driver takes it.
"""

from __future__ import annotations

import re
from collections.abc import Callable, Mapping
from dataclasses import dataclass
from functools import cached_property
from typing import Any


@dataclass(frozen=True)
class Dialect:
    """What is in quotes and what is a comment, as far as databases differ."""

    #: The quotes around texts, and those around names. ``[`` ends with ``]``.
    text_quotes: str = "'"
    name_quotes: str = '"'
    #: The quotes in which a backslash takes the next character with it.
    backslash_in: str = ""
    #: ``E'...'``, in which a backslash does.
    has_e_texts: bool = False
    #: ``$$...$$`` and ``$tag$...$tag$``.
    has_dollar_texts: bool = False
    has_nested_comments: bool = False
    #: ``#`` begins a comment.
    has_hash_comments: bool = False
    #: ``--`` only begins a comment before a space or another control character.
    dashes_need_a_space: bool = False
    #: ``/*! ... */`` is run or skipped, as the version of the server has it.
    has_marked_comments: bool = False


@dataclass(frozen=True)
class Name:
    """A place where a value goes."""

    name: str


@dataclass(frozen=True)
class Statement:
    #: The text as the database gets it, with a :class:`Name` for each value.
    parts: tuple[str | Name, ...]
    #: Its code alone: a space for each comment, and nothing in the quotes.
    code: str

    @property
    def names(self) -> tuple[str, ...]:
        """Each name once, in the order of the text."""
        return tuple(dict.fromkeys(part.name for part in self.parts if isinstance(part, Name)))

    def text(
        self, placeholder: Callable[[str], str], plain: Callable[[str], str] = lambda text: text
    ) -> str:
        """The text for a driver: *placeholder* writes a name, *plain* the rest."""
        return "".join(
            placeholder(part.name) if isinstance(part, Name) else plain(part)
            for part in self.parts
        )

    @cached_property
    def words(self) -> str:
        """The code in capitals, from its first word on, with one space between words.
        (A database skips a `;` before it, and some skip signs that nobody sees.)"""
        return " ".join(self.code.translate(_INVISIBLE).upper().split()).lstrip("(; ")

    @property
    def is_several(self) -> bool:
        if _HAS_A_BODY.match(self.words):
            return False
        return sum(1 for part in self.code.split(";") if part.strip()) > 1


#: What SQLite (U+FEFF) and DuckDB take for a space, and Python doesn't.
_INVISIBLE = dict.fromkeys((0x180E, 0x200B, 0x200C, 0x200D, 0x2060, 0xFEFF), " ")

#: ``EXPLAIN`` that runs what it explains.
RUNS_WHAT_IT_EXPLAINS = re.compile(r"EXPLAIN ?(?:ANALY[SZ]E\b|\([^)]*\bANALY[SZ]E\b)")

#: What can have whole statements in it: a trigger, a function, a procedure.
_HAS_A_BODY = re.compile(r"(?:CREATE|ALTER)\b[^;]*\bBEGIN\b")

_VALUE = re.compile(r"%\(([^()]*)\)s")
_MAYBE_VALUE = re.compile(r"%\(([^()]*)\)")
# As Postgres has them: any character beyond ASCII counts as a letter.
_WORD = re.compile(r"[A-Za-z_\x80-\U0010ffff][\w$\x80-\U0010ffff]*")
_NUMBER = re.compile(r"[0-9]+")
_TAG = re.compile(r"\$(?:[A-Za-z_\x80-\U0010ffff][A-Za-z0-9_\x80-\U0010ffff]*)?\$")
_COMMENT_EDGE = re.compile(r"/\*|\*/")


class _Reader:
    def __init__(
        self,
        sql: str,
        dialect: Dialect,
        params: Mapping[str, Any] | None,
        *,
        finds_names: bool = True,
    ) -> None:
        self.sql = sql
        self.dialect = dialect
        self.params = params
        self.finds_names = finds_names
        self.parts: list[str | Name] = []
        self.code: list[str] = []
        self.text = ""

    def read(self) -> Statement:
        sql, at = self.sql, 0
        if "\0" in sql:
            raise ValueError("the character NUL can't be in a statement.")
        while at < len(sql):
            at = self._next(at)
        self._end_of_text()
        return Statement(tuple(self.parts), "".join(self.code))

    def _end_of_text(self) -> None:
        if self.text:
            self.parts.append(self.text)
            self.text = ""

    def _take(self, start: int, end: int, code: str | None = None) -> int:
        taken = self.sql[start:end]
        if self.params is not None:
            taken = taken.replace("%%", "%")
        self.text += taken
        self.code.append(taken if code is None else code)
        return end

    def _next(self, at: int) -> int:
        """Takes what begins at *at*, and says where it ends."""
        sql, dialect = self.sql, self.dialect
        sign = sql[at]
        if sign in dialect.text_quotes or sign in dialect.name_quotes:
            return self._quoted(at, at, sign in dialect.backslash_in)
        if sign == "%":
            return self._percent(at)
        if sql.startswith("--", at) and (
            not dialect.dashes_need_a_space or sql[at + 2 : at + 3] <= " " or sql[at + 2] == "\x7f"
        ):
            return self._line_comment(at)
        if sign == "#" and dialect.has_hash_comments:
            return self._line_comment(at)
        if sql.startswith("/*", at):
            if dialect.has_marked_comments and sql.startswith(("/*!", "/*M!"), at):
                raise ValueError(
                    "a comment that begins with `/*!` is run by one version of the server and "
                    "skipped by another. Write the statement without it."
                )
            return self._take(at, self._end_of_comment(at), " ")
        if sign == "$" and dialect.has_dollar_texts and (tag := _TAG.match(sql, at)):
            end = sql.find(tag[0], tag.end())
            end = len(sql) if end < 0 else end + len(tag[0])
            self._refuse_a_value_in(sql[at:end], "$$")
            return self._take(at, end, "''")
        if word := _WORD.match(sql, at):
            if dialect.has_e_texts and word[0] in ("e", "E") and sql[word.end() :][:1] == "'":
                return self._quoted(at, word.end(), True)
            return self._take(at, word.end())
        if number := _NUMBER.match(sql, at):
            return self._take(at, number.end())
        return self._take(at, at + 1)

    def _quoted(self, start: int, at: int, has_backslashes: bool) -> int:
        """A text, or a name in quotes, from *start* on, whose quote is at *at*."""
        sql, quote = self.sql, self.sql[at]
        closing = "]" if quote == "[" else quote
        signs = re.compile(rf"[\\{re.escape(closing)}]" if has_backslashes else re.escape(closing))
        end = at + 1
        while True:
            sign = signs.search(sql, end)
            if sign is None:
                end = len(sql)
                break
            end = sign.end()
            if sign[0] == "\\" or sql.startswith(closing, end):
                end += 1
                continue
            break
        end = min(end, len(sql))
        self._refuse_a_value_in(sql[start:end], quote)
        return self._take(start, end, "''" if quote in self.dialect.text_quotes else '""')

    def _line_comment(self, at: int) -> int:
        end = self.sql.find("\n", at)
        end = len(self.sql) if end < 0 else end
        if "\r" in self.sql[at:end].removesuffix("\r" if end < len(self.sql) else ""):
            raise ValueError(
                "there is a carriage return in a comment, and some databases end the comment "
                "there. Write a line feed."
            )
        return self._take(at, end, " ")

    def _end_of_comment(self, at: int) -> int:
        if not self.dialect.has_nested_comments:
            end = self.sql.find("*/", at + 2)
            return len(self.sql) if end < 0 else end + 2
        depth, end = 1, at + 2
        while depth:
            edge = _COMMENT_EDGE.search(self.sql, end)
            if edge is None:
                return len(self.sql)
            depth += 1 if edge[0] == "/*" else -1
            end = edge.end()
        return end

    def _percent(self, at: int) -> int:
        sql = self.sql
        if not self.finds_names:
            return self._take(at, at + 1)
        if sql.startswith("%%", at):
            return self._take(at, at + 2)
        if value := _VALUE.match(sql, at):
            name = value[1]
            if self.params is None or name not in self.params:
                raise ValueError(f"there is no value for %({name})s in `params`.")
            self._end_of_text()
            self.parts.append(Name(name))
            self.code.append(" ? ")
            return value.end()
        maybe = _MAYBE_VALUE.match(sql, at)
        if maybe and maybe[1] in (self.params or {}):
            raise ValueError(f"write %({maybe[1]})s for the value of {maybe[1]!r}, with an s at the end.")
        return self._take(at, at + 1)

    def _refuse_a_value_in(self, quoted: str, quote: str) -> None:
        """A text in quotes is the text itself: a value never gets in there."""
        value = next(
            (found for found in re.finditer(r"%%|%\(([^()]*)\)s", quoted) if found[1] is not None),
            None,
        )
        if value is None or not self.finds_names:
            return
        name = value[0]
        if quote in self.dialect.name_quotes:
            raise ValueError(
                f"{name} stands in quotes, as the name of a table or a column. A value can't "
                "be a name: write the name out."
            )
        inside = quoted[len(quote) : -len(quote)]
        if inside == name:
            raise ValueError(f"{name} stands in quotes, where nothing is filled in. Take the quotes away.")
        raise ValueError(
            f"{name} stands in quotes, where nothing is filled in. Take the quotes away, and "
            f"put the rest into the value: `LIKE {name}`, with `{value[1]}: \"%...%\"` in `params`."
        )


def read(sql: str, dialect: Dialect, params: Mapping[str, Any] | None) -> Statement:
    """What *sql* is for a database with *dialect*. With *params*, ``%%`` is ``%``;
    any other ``%`` is one. Raises ``ValueError`` for a name that has no value, for
    one in quotes, and for what databases read in more than one way."""
    return _Reader(sql, dialect, params).read()


def code_alone(sql: str, dialect: Dialect) -> Statement:
    """*sql* with every ``%`` left as it is, for a driver that finds the names itself."""
    return _Reader(sql, dialect, None, finds_names=False).read()
