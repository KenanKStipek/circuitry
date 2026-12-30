"""What somebody has put into a form so far, and the answer that it is.

electricity has a port in ``electricity-ask/src/draft.rs``, which Circuitry Studio
uses, too.
"""

from __future__ import annotations

from collections.abc import Mapping, Sequence
from dataclasses import dataclass, field
from typing import Any

from .form import Looked, Places, as_text, look_at_answer, still_fitting


@dataclass
class Draft:
    """What is in one field."""

    #: What is typed. Of a list without options, each line is an entry.
    text: str = ""
    #: The places of what is chosen, in the order in which it is to be. The entries of
    #: ``own`` have the places after the last option.
    chosen: list[int] = field(default_factory=list)
    #: The answers of one's own beside the options. Only the chosen ones count.
    own: list[str] = field(default_factory=list)
    yes: bool | None = None


def is_switch(entry: Mapping[str, Any]) -> bool:
    return entry["type"] == "boolean" and entry.get("options") is None


def _typed(value: Any) -> str:
    return "" if value is None else as_text(value)


def _same(left: Any, right: Any) -> bool:
    return bool(left == right) and as_text(left) == as_text(right)


def first_drafts(form: Mapping[str, Any], filled_in: Any = None, *, places: Places | None = None) -> list[Draft]:
    """What the fields have when the form opens: what still fits of *filled_in*, which
    somebody has answered before the form changed, and else their defaults."""
    kept = still_fitting(form, filled_in, places=places)
    return [_first_draft(entry, kept.get(entry["name"], entry.get("default"))) for entry in form["fields"]]


def _first_draft(entry: Mapping[str, Any], first: Any) -> Draft:
    draft, options = Draft(), entry.get("options")
    if first is None:
        return draft
    entries = first if isinstance(first, list) else [first]
    if options is not None:
        for value in entries:
            place = next((at for at, option in enumerate(options) if _same(option["value"], value)), None)
            if place is None:
                draft.own.append(_typed(value))
                place = len(options) + len(draft.own) - 1
            draft.chosen.append(place)
    elif is_switch(entry):
        draft.yes = first
    else:
        draft.text = "\n".join(_typed(value) for value in entries)
    return draft


def answer_to(entry: Mapping[str, Any], draft: Draft) -> Any:
    """The answer to one field. A field that somebody has cleared is ``None``: without a
    value it would get its default."""
    options, is_list = entry.get("options"), entry["type"] == "array"
    if options is not None:
        chosen = []
        for place in draft.chosen:
            own = place - len(options)
            if own < 0:
                chosen.append(options[place]["value"])
            # As an empty line in a list without options.
            elif own < len(draft.own) and not (is_list and not draft.own[own].strip()):
                chosen.append(draft.own[own])
        return chosen if is_list else next(iter(chosen), None)
    if is_switch(entry):
        return draft.yes
    if not is_list:
        return draft.text
    default = entry.get("default") or []
    texts = [_typed(value) for value in default]
    if default and draft.text == "\n".join(texts):
        return default
    lines = (line.strip() for line in draft.text.split("\n"))
    # An entry that was there stays a number or true or false.
    return [default[texts.index(line)] if line in texts else line for line in lines if line]


def look_at_drafts(form: Mapping[str, Any], drafts: Sequence[Draft], *, places: Places | None = None) -> Looked:
    given = {entry["name"]: answer_to(entry, draft) for entry, draft in zip(form["fields"], drafts, strict=True)}
    return look_at_answer(form, given["value"] if form["single"] else given, places=places)
