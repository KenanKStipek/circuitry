"""A prompt that is far too large says so (#1093).

Over :data:`LARGE_PROMPT_BYTES` of text, which few models read whole, the
prompt is still sent, and ``meta.warnings`` names its size and the largest
value in it, by the path the document writes.
"""

from __future__ import annotations

import re
from collections.abc import Iterable, Mapping
from typing import Any

from .prompt_compose import render_with_composition
from .template_quote import without_quotes
from .templates import TemplateError

LARGE_PROMPT_BYTES = 1024 * 1024

#: A tag that puts a value into the text: ``{{path}}``, ``{{{path}}}``,
#: ``{{&path}}``, ``{{#path}}`` or ``{{> name}}``.
_VALUE_TAG = re.compile(r"\{\{([{&#>]?)[ \t]*([A-Za-z0-9_][A-Za-z0-9_.-]*)[ \t]*\}")


def _tags(template: str, declared: Mapping[str, str], seen: set[str]) -> Iterable[tuple[str, str]]:
    """``(path, a tag that renders to its value alone)`` for every value
    *template* names, the ones of its declared prompts in their place."""
    for sigil, path in _VALUE_TAG.findall(without_quotes(template)):
        if sigil != ">":
            yield path, f"{{{{{{{path}}}}}}}"
        elif path not in declared:
            yield path, f"{{{{> {path}}}}}"
        elif path not in seen:
            seen.add(path)
            yield from _tags(declared[path], declared, seen)


def _size(text: str) -> int:
    return len(text.encode("utf-8", "replace"))


def large_prompt_warning(
    prompt: str,
    *,
    templates: Iterable[str],
    files: Iterable[tuple[str, str]],
    ctx: Mapping[str, Any],
    declared: Mapping[str, str],
    known_effect_names: frozenset[str],
) -> str | None:
    """The warning for *prompt*, or ``None`` when it isn't too large.
    *templates* are the texts it was rendered from; *files* are the
    ``(path, text)`` pairs of the ones sent as they are, by the path that
    names the file."""
    size = _size(prompt)
    if size <= LARGE_PROMPT_BYTES:
        return None
    named = [(f"the file that {path} names", _size(text)) for path, text in files]
    seen: set[str] = set()
    for template in templates:
        for path, tag in _tags(template, declared, seen):
            try:
                value = render_with_composition(
                    tag, ctx, declared=declared, known_effect_names=known_effect_names, escape=False
                )
            except TemplateError:
                # Not a tag for the prompt itself, which rendered: `{{{> x}}}`.
                continue
            named.append((path, _size(value)))
    warning = f"the prompt has {_megabytes(size)} of text, more than most models read"
    largest = max(named, key=lambda item: item[1], default=("", 0))
    if largest[1] > 0:
        warning += f"; the largest value in it is {largest[0]}, with {_megabytes(largest[1])}"
    return warning


def _megabytes(size: int) -> str:
    return f"{size / LARGE_PROMPT_BYTES:.1f} MB"
