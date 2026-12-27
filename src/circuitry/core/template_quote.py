"""Text in a template that no rendering takes for tags (#1096).

A template has no other way to write a ``{{`` that is text than other
delimiters: ``{{=<0% %0>=}}`` before the text and ``<0%={{ }}=%0>`` after it.
One pair is enough for a text of any length, whatever tags there are in it. The
number is the first one that makes a delimiter which the text doesn't have.

chevron reads that by itself. Code that looks for tags with a pattern doesn't,
and goes through :func:`without_quotes` or :func:`outside_quotes`.
"""

from __future__ import annotations

import itertools
import re
from collections.abc import Callable, Iterator

__all__ = ["as_template", "outside_quotes", "quoted_at", "without_quotes"]

_OPENING = re.compile(r"\{\{=<([0-9]+)% %\1>=\}\}")
_DELIMITER = re.compile(r"<([0-9]+)%")
_BRACES = re.compile(r"\{\{+|\{\Z")


def as_template(text: str, *, before_a_tag: bool = False) -> str:
    """The template that renders to *text*, whatever tags there are in it.

    *before_a_tag*: a tag comes right after it, which a brace at its end would
    become a part of."""
    start = text.find("{{")
    end = text.rfind("{{") + 2
    if before_a_tag and text.endswith("{"):
        end = len(text)
        start = end - 1 if start < 0 else start
    if start < 0:
        return text
    stretch = text[start:end]
    taken = set(_DELIMITER.findall(stretch))
    number = next(number for number in map(str, itertools.count()) if number not in taken)
    opening, closing = f"{{{{=<{number}% %{number}>=}}}}", _closing(number)
    return text[:start] + opening + stretch + closing + text[end:]


def _closing(number: str) -> str:
    return f"<{number}%={{{{ }}}}=%{number}>"


def quoted_at(template: str, start: int) -> tuple[str, int] | None:
    """The text that is quoted from *start* on, and where its quote ends."""
    opening = _OPENING.match(template, start)
    if opening is None:
        return None
    closing = _closing(opening[1])
    end = template.find(f"<{opening[1]}%", opening.end())
    if end < 0 or not template.startswith(closing, end):
        return None
    return template[opening.end() : end], end + len(closing)


def _parts(template: str) -> Iterator[tuple[str, str | None]]:
    """*template* in parts, each with the text that it quotes, if it is a quote."""
    done = at = 0
    while (at := template.find("{{=<", at)) >= 0:
        quoted = quoted_at(template, at)
        if quoted is None:
            at += 1
            continue
        yield template[done:at], None
        yield template[at : quoted[1]], quoted[0]
        done = at = quoted[1]
    yield template[done:], None


def outside_quotes(change: Callable[[str], str], template: str) -> str:
    """*template* with *change* made to all of it but what is quoted."""
    return "".join(
        change(part) if quoted is None else part for part, quoted in _parts(template)
    )


def without_quotes(template: str, brace: str = "x") -> str:
    """*template* with each text that is quoted as it reads, but *brace* for a
    ``{`` that would open a tag: what is left of tags are those of the template."""
    return "".join(
        part if quoted is None else _BRACES.sub(lambda run: brace * len(run[0]), quoted)
        for part, quoted in _parts(template)
    )
