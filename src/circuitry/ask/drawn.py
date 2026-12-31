"""A form that is drawn, and filled in key by key.

:class:`DrawnForm` does no input and no output: a :class:`Key` gives the next state,
and :meth:`DrawnForm.lines` says what it looks like, as spans of text with the *name*
of a style. So nothing here knows where it is drawn. electricity has a port in
``electricity-ask/src/drawn.rs``, which osi draws, too; ``tests/ask/drawn.json`` holds
both to the same lines.
"""

from __future__ import annotations

import json
from collections.abc import Mapping, Sequence
from copy import deepcopy
from dataclasses import dataclass, field
from datetime import date
from functools import lru_cache
from typing import Any, Literal

from .cells import (
    clusters,
    cut,
    cut_before,
    first_in,
    last_in,
    one_line_as_it_is,
    rows,
    width,
    wrapped,
)
from .draft import Draft, first_drafts, is_switch, look_at_drafts
from .form import (
    NEEDS_AN_ANSWER,
    Places,
    all_lines,
    as_text,
    default_answer,
    joined,
    one_line,
)
from .plain import is_numbered, shown_value, whole_answer

Style = Literal["", "accent", "rule", "key", "dim", "bold", "done", "error", "chosen", "field", "caret"]
Span = tuple[str, Style]
Line = list[Span]

#: A list with more options than this is filtered by typing, and shows some of them.
_MAX_NUMBERED = 8
_MAX_BOX = 100
#: How many lines a box for a text begins with.
_FIRST_LINES = 4
#: The lines above the form that a long text before it leaves, beside those that the
#: terminal keeps for the run anyway.
_LEFT_FREE = 2
_SMALLEST = (30, 10)
_SLIDER = 12
_WEEKDAYS = ("Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday")
#: Up to here, a number has its next one in both engines.
_EXACT = 2**53


@dataclass(frozen=True)
class Key:
    """``text`` and ``paste`` have a *text*. The others are ``enter``, ``newline``,
    ``tab``, ``shift+tab``, ``esc``, ``up``, ``down``, ``left``, ``right``, ``home``,
    ``end``, ``page-up``, ``page-down``, ``alt+up``, ``alt+down``, ``word-left``,
    ``word-right``, ``backspace``, ``delete``, ``delete-word``, ``delete-line`` and
    ``ctrl+g``."""

    name: str
    text: str = ""


@dataclass(frozen=True)
class Did:
    """What a key came to, beside another look of the form."""

    kind: Literal["something", "later", "editor", "answer"] = "something"
    answer: Any = None


@dataclass(frozen=True)
class Clock:
    """What only the one who shows the form knows."""

    waited_s: int
    #: Of the countdown, if there is one.
    remaining_ms: int | None = None
    stands: bool = False
    #: Whether nothing else of the run works. None if that isn't known.
    is_paused: bool | None = None


@dataclass
class _View:
    """Where somebody is in a field."""

    #: The options and the answers of one's own, as they stand in the list.
    places: list[int] = field(default_factory=list)
    at: int = 0
    caret: int = 0
    filter: str = ""
    #: The paths that what is typed can go on to.
    paths: list[str] = field(default_factory=list)


@dataclass
class _Reader:
    text: str
    top: int = 0


@dataclass
class _Body:
    lines: list[Line] = field(default_factory=list)
    #: The first and the last line that have to be seen.
    seen: tuple[int, int] = (0, 0)


#: The lines of a field, and the first and the last of them that have to be seen.
_FieldLines = tuple[list[Line], tuple[int, int]]

_SOMETHING = Did()


class DrawnForm:
    """*question* is what ``question.json`` has."""

    def __init__(
        self,
        question: Mapping[str, Any],
        *,
        size: tuple[int, int],
        today: date,
        places: Places | None = None,
    ) -> None:
        self._question = question
        self._form: Mapping[str, Any] = question["form"]
        self._fields: Sequence[Mapping[str, Any]] = self._form["fields"]
        self._places = places
        self._today = today
        self._size = size
        self._drafts = first_drafts(self._form, question.get("filled_in"), places=places)
        self._views = [_first_view(entry, draft) for entry, draft in zip(self._fields, self._drafts, strict=True)]
        #: The pages: which fields each one has.
        self._pages: list[list[int]] = []
        for at, entry in enumerate(self._fields):
            if at == 0 or entry.get("page") != self._fields[at - 1].get("page"):
                self._pages.append([])
            self._pages[-1].append(at)
        self._has_review = len(self._pages) > 1
        self._ctrl_c = "Stop the Run"
        self._ctrl_c_is_as_esc = False
        #: The fields whose mistakes are shown, and the pages that were gone through.
        self._judged: set[int] = set()
        self._gone_through: set[int] = set()
        self._message: str | None = None
        self._reader: _Reader | None = None
        self._scrolled = 0
        self._look()
        #: The field that takes the keys, or None for the look at all answers.
        self._focus: int | None = next(iter(self._asked), None)

    # What the terminal does.

    def resize(self, size: tuple[int, int]) -> None:
        self._size = size

    def ctrl_c_does(self, verb: str, *, as_esc: bool = False) -> None:
        """What ``ctrl+c`` is said to do, if it doesn't stop the run. If ``esc`` does the
        same, as in ``cof answer``, which electricity doesn't have, only one is shown."""
        self._ctrl_c = verb
        self._ctrl_c_is_as_esc = as_esc

    def text_to_edit(self) -> str:
        """What ``ctrl+g`` opens in an editor."""
        return "" if self._focus is None else self._drafts[self._focus].text

    def edited(self, text: str) -> None:
        if self._focus is not None:
            text = all_lines(text).rstrip("\n")
            self._drafts[self._focus].text = text
            self._views[self._focus].caret = len(text)
            self._message = None
            self._look()

    def not_edited(self, why: str) -> None:
        """No editor could be opened."""
        self._message = why

    def refused(self, why: str) -> None:
        """The run hasn't taken the answer."""
        self._message = f"The answer can't be taken: {why}"
        self._reader = None
        if self._has_review:
            self._focus = None

    def key(self, key: Key) -> Did:
        if self._reader is not None:
            return self._read_on(self._reader, key)
        if key.name == "esc":
            return Did("later")
        before, message = self._focus, self._message
        filled_in = None if message is None else deepcopy(self._drafts)
        self._message = None
        did = self._review_key(key) if self._focus is None else self._field_key(self._focus, key)
        self._look()
        if self._message is None and filled_in == self._drafts:
            # Else it was about another answer.
            self._message = message
        if self._focus is not None and self._focus not in self._asked:
            self._focus = next((at for at in reversed(self._asked) if at < self._fields_before(before)), None)
            if self._focus is None and self._asked:
                self._focus = self._asked[0]
        if self._focus != before:
            self._scrolled = 0
            if before is not None and not _is_empty(self._drafts[before]):
                self._judged.add(before)
        return did

    def _fields_before(self, at: int | None) -> int:
        return len(self._fields) if at is None else at + 1

    # What is in it.

    def _look(self) -> None:
        looked = look_at_drafts(self._form, self._drafts, places=self._places)
        names = [entry["name"] for entry in self._fields]
        self._answer = looked.answer
        self._values = looked.values
        self._asked = [at for at, name in enumerate(names) if name in looked.asked]
        self._wrong = {names.index(each.at): each.message for each in looked.problems if each.at in looked.asked}
        #: What is wrong with a field that isn't asked: its ``when``.
        self._others = [each.sentence() for each in looked.problems if each.at not in looked.asked]

    def _page_of(self, at: int) -> int:
        return next(number for number, page in enumerate(self._pages) if at in page)

    def _shown_pages(self) -> list[int]:
        return [number for number, page in enumerate(self._pages) if any(at in self._asked for at in page)]

    def _on_page(self, at: int) -> list[int]:
        return [each for each in self._pages[self._page_of(at)] if each in self._asked]

    def _next(self, at: int) -> int | None:
        return next((each for each in self._asked if each > at), None)

    def _before(self, at: int | None) -> int | None:
        return next((each for each in reversed(self._asked) if at is None or each < at), None)

    def _is_list(self, at: int) -> bool:
        """If its options stand below each other."""
        return self._fields[at].get("options") is not None and not self._is_row_of_options(at)

    def _is_row_of_options(self, at: int) -> bool:
        entry = self._fields[at]
        options = entry.get("options")
        if options is None or len(options) > _MAX_NUMBERED or entry.get("other") or entry.get("order"):
            return False
        if len(self._on_page(at)) < 2 or any("description" in it or "preview" in it for it in options):
            return False
        room = self._size[0] - 4 - self._label_width(at)
        return sum(width(option["label"]) + 5 for option in options) - 3 <= room

    def _is_filtered(self, at: int) -> bool:
        return self._is_list(at) and len(self._fields[at]["options"]) > _MAX_NUMBERED

    def _rows(self, at: int) -> list[int | None]:
        """The places of the options and of one's own answers as they are listed, and
        None for a new one."""
        entry, draft, view = self._fields[at], self._drafts[at], self._views[at]
        options = entry["options"]
        looked_for = view.filter.strip().lower()
        shown: list[int | None] = [
            place
            for place in view.places
            if place >= len(options)
            or not looked_for
            or looked_for in options[place]["label"].lower()
            or looked_for in as_text(options[place]["value"]).lower()
        ]
        has_room = all(own.strip() for own in draft.own) if entry["type"] == "array" else not draft.own
        return [*shown, None] if entry.get("other") and has_room else shown

    def _own_at(self, at: int) -> int | None:
        """If the cursor stands on an answer of one's own, its number."""
        if not self._is_list(at):
            return None
        listed, options = self._rows(at), self._fields[at]["options"]
        if not listed:
            return None
        place = listed[min(self._views[at].at, len(listed) - 1)]
        if place is None:
            return len(self._drafts[at].own)
        return place - len(options) if place >= len(options) else None

    # The keys.

    def _review_key(self, key: Key) -> Did:
        if key.name == "enter":
            return self._send()
        if key.name in ("shift+tab", "left"):
            self._focus = self._before(None)
        elif key.name in ("up", "page-up"):
            self._scrolled -= 1 if key.name == "up" else 10
        elif key.name in ("down", "page-down"):
            self._scrolled += 1 if key.name == "down" else 10
        return _SOMETHING

    def _field_key(self, at: int, key: Key) -> Did:
        name = key.name
        if name != "tab":
            self._views[at].paths = []
        if name == "page-down" or (name == "text" and key.text == "v" and not self._takes_text(at)):
            text = self._more_to_read(at, self._fields_of_page(at))
            if text is not None:
                self._reader = _Reader(text)
            return _SOMETHING
        if name == "tab":
            if not self._complete(at):
                following = self._next(at)
                if following is not None or self._has_review:
                    self._leave_page(at, following)
        elif name == "shift+tab":
            before = self._before(at)
            self._focus = at if before is None else before
        elif name == "enter":
            return self._enter(at)
        elif name == "ctrl+g":
            return Did("editor") if self._is_box(at) else _SOMETHING
        elif not self._change(at, key):
            if name == "up":
                self._go(at, self._before(at))
            elif name == "down":
                self._go(at, self._next(at))
            elif name == "left" and self._is_list(at):
                self._turn_page(at, -1)
            elif name == "right" and self._is_list(at):
                self._turn_page(at, 1)
        return _SOMETHING

    def _go(self, at: int, to: int | None) -> None:
        if to is not None and self._page_of(to) == self._page_of(at):
            self._focus = to

    def _turn_page(self, at: int, by: int) -> None:
        pages = self._shown_pages()
        to = pages.index(self._page_of(at)) + by
        if 0 <= to < len(pages):
            self._leave_page(at, next(each for each in self._pages[pages[to]] if each in self._asked))
        elif to == len(pages) and self._has_review:
            self._leave_page(at, None)

    def _leave_page(self, at: int, to: int | None) -> None:
        if to is None or self._page_of(to) > self._page_of(at):
            self._gone_through.add(self._page_of(at))
        self._focus = to

    def _enter(self, at: int) -> Did:
        if self._is_list(at) and self._fields[at]["type"] != "array":
            self._choose(at)
            self._look()
        page = self._on_page(at)
        following = self._next(at)
        if following in page and (self._is_list(at) or not self._has_review):
            self._focus = following
            return _SOMETHING
        wrong = next((each for each in page if each in self._wrong), None)
        if wrong is not None:
            self._judged.update(page)
            self._focus = wrong
            return _SOMETHING
        if not self._has_review:
            return self._send()
        self._leave_page(at, self._next(page[-1]))
        return _SOMETHING

    def _send(self) -> Did:
        if self._wrong:
            self._judged.update(self._wrong)
            self._focus = min(self._wrong)
        elif self._others:
            self._message = f"The answer can't be taken: {joined(self._others)}"
        else:
            return Did("answer", self._answer)
        return _SOMETHING

    def _choose(self, at: int) -> None:
        """What the cursor stands on is the answer to a field with one."""
        listed, view = self._rows(at), self._views[at]
        if not listed:
            return
        place = listed[min(view.at, len(listed) - 1)]
        if place is None:
            place = self._new_own(at)
        self._drafts[at].chosen = [place]

    def _new_own(self, at: int) -> int:
        draft = self._drafts[at]
        draft.own.append("")
        place = len(self._fields[at]["options"]) + len(draft.own) - 1
        self._views[at].places.append(place)
        self._views[at].caret = 0
        return place

    def _tick(self, at: int, place: int) -> None:
        draft, view = self._drafts[at], self._views[at]
        ticked = set(draft.chosen) ^ {place}
        draft.chosen = [each for each in view.places if each in ticked]

    def _takes_text(self, at: int) -> bool:
        """If letters go into what is typed there."""
        entry = self._fields[at]
        if entry.get("options") is None:
            return not is_switch(entry)
        return self._is_filtered(at) or self._own_at(at) is not None

    def _is_box(self, at: int) -> bool:
        entry = self._fields[at]
        is_free = entry["type"] == "array" and entry.get("options") is None
        return is_free or entry.get("lines", 1) > 1

    def _change(self, at: int, key: Key) -> bool:
        """False if the field has nothing to do with *key*."""
        entry, draft, view = self._fields[at], self._drafts[at], self._views[at]
        if self._is_list(at):
            return self._change_list(at, key)
        if entry.get("options") is not None:
            return self._change_row(at, key)
        if is_switch(entry):
            if key.name in ("left", "right") or key == Key("text", " "):
                draft.yes = not draft.yes
                return True
            return False
        if entry["type"] in ("integer", "number") and key.name in ("left", "right"):
            draft.text = _next_number(entry, draft.text, 1 if key.name == "right" else -1)
            view.caret = len(draft.text)
            return True
        if self._is_box(at) and key.name in ("up", "down"):
            return self._move_in_box(at, -1 if key.name == "up" else 1)
        edited = _edit(draft.text, view.caret, key, has_lines=self._is_box(at))
        if edited is None:
            return False
        draft.text, view.caret = edited
        return True

    def _change_row(self, at: int, key: Key) -> bool:
        entry, draft, view = self._fields[at], self._drafts[at], self._views[at]
        if key.name not in ("left", "right"):
            if key == Key("text", " ") and entry["type"] == "array":
                self._tick(at, view.at)
                return True
            return False
        last = len(entry["options"]) - 1
        if entry["type"] == "array" or draft.chosen:
            view.at = min(last, max(0, view.at + (1 if key.name == "right" else -1)))
        if entry["type"] != "array":
            draft.chosen = [view.at]
        return True

    def _change_list(self, at: int, key: Key) -> bool:
        entry, draft, view = self._fields[at], self._drafts[at], self._views[at]
        listed, several = self._rows(at), entry["type"] == "array"
        view.at = max(0, min(view.at, len(listed) - 1))
        if key.name in ("up", "down"):
            to = view.at + (1 if key.name == "down" else -1)
            if not 0 <= to < len(listed):
                return False
            self._move_to(at, to)
            return True
        if key.name in ("alt+up", "alt+down") and entry.get("order"):
            to = view.at + (1 if key.name == "alt+down" else -1)
            if 0 <= to < len(listed) and listed[view.at] is not None and listed[to] is not None:
                one, other = (view.places.index(listed[each] or 0) for each in (view.at, to))
                view.places[one], view.places[other] = view.places[other], view.places[one]
                draft.chosen = [each for each in view.places if each in draft.chosen]
                view.at = to
            return True
        own = self._own_at(at)
        if own is not None:
            is_new = own == len(draft.own)
            edited = _edit("" if is_new else draft.own[own], 0 if is_new else view.caret, key, has_lines=False)
            if edited is None or (is_new and not edited[0]):
                return False
            if is_new:
                place = self._new_own(at)
                if several:
                    self._tick(at, place)
                else:
                    draft.chosen = [place]
            draft.own[own], view.caret = edited
            return True
        if key == Key("text", " ") and several:
            if listed:
                place = listed[view.at] or 0
                self._tick(at, place)
                # The next one is looked for in all of them.
                view.filter = ""
                view.at = self._rows(at).index(place)
            return True
        if self._is_filtered(at):
            edited = _edit(view.filter, len(view.filter), key, has_lines=False)
            if edited is None or key.name in ("left", "right", "home", "end", "word-left", "word-right"):
                return False
            view.filter = edited[0]
            self._go_to_first(at)
            return True
        if key.name == "text" and key.text in tuple("123456789") and is_numbered(entry):
            to = int(key.text) - 1
            if to < len(listed):
                self._move_to(at, to)
                if self._own_at(at) is None:
                    if several:
                        self._tick(at, listed[to] or 0)
                    else:
                        self._enter(at)
            return True
        return False

    def _go_to_first(self, at: int) -> None:
        """To the first option that fits the filter."""
        listed, count = self._rows(at), len(self._fields[at]["options"])
        first = next((row for row, place in enumerate(listed) if place is not None and place < count), None)
        if first is not None:
            self._move_to(at, first)
        elif listed:
            self._make_filter_own(at)

    def _make_filter_own(self, at: int) -> None:
        """No option has it in it, so all of it is an answer of one's own, and the whole
        list is there again."""
        draft, view = self._drafts[at], self._views[at]
        several = self._fields[at]["type"] == "array"
        # A field with one answer has one of one's own.
        free = next((own for own, text in enumerate(draft.own) if not several or not text.strip()), None)
        place = self._new_own(at) if free is None else len(self._fields[at]["options"]) + free
        draft.own[place - len(self._fields[at]["options"])] = view.filter
        view.caret, view.filter = len(view.filter), ""
        if not several:
            draft.chosen = [place]
        elif place not in draft.chosen:
            self._tick(at, place)
        view.at = self._rows(at).index(place)

    def _move_to(self, at: int, to: int) -> None:
        view, draft = self._views[at], self._drafts[at]
        view.at = to
        own = self._own_at(at)
        if own is not None:
            view.caret = len(draft.own[own]) if own < len(draft.own) else 0
        if self._fields[at]["type"] != "array":
            place = self._rows(at)[to]
            draft.chosen = [] if place is None else [place]

    def _move_in_box(self, at: int, by: int) -> bool:
        draft, view = self._drafts[at], self._views[at]
        found = _rows_once(draft.text, self._box_width() - 2)
        row = _row_of(found, view.caret)
        if not 0 <= row + by < len(found):
            return False
        column = width(draft.text[found[row][0] : view.caret])
        start, end = found[row + by]
        view.caret, used = start, 0
        for cluster in clusters(draft.text[start:end]):
            used += width(cluster)
            is_behind = view.caret + len(cluster) == end and row + by + 1 < len(found) and found[row + by + 1][0] == end
            if used > column or is_behind:
                break
            view.caret += len(cluster)
        return True

    def _complete(self, at: int) -> bool:
        """Go on with the path that is typed. False if there is nothing to add."""
        entry, draft, view = self._fields[at], self._drafts[at], self._views[at]
        if entry.get("format") not in ("file", "folder") or self._places is None or view.paths:
            return False
        folder, slash, begun = draft.text.rpartition("/")
        looked_in = folder + slash
        if looked_in.startswith("~/"):
            looked_in = f"{(self._places.home() or '~').rstrip('/')}/{looked_in[2:]}"
        fits = sorted(
            name + ("/" if is_folder else "")
            for name, is_folder in self._places.inside(looked_in)
            if name.startswith(begun)
            and (is_folder or entry["format"] == "file")
            and (begun.startswith(".") or not name.startswith("."))
        )
        if not fits:
            return False
        common = _common_start(fits)
        if len(common) > len(begun):
            draft.text = folder + slash + common
            view.caret = len(draft.text)
            view.paths = fits if len(fits) > 1 else []
            return True
        if len(fits) > 1:
            view.paths = fits
            return True
        return False

    def _read_on(self, reader: _Reader, key: Key) -> Did:
        page = max(1, self._size[1] - 7)
        steps = {"up": -1, "down": 1, "page-up": -page, "page-down": page, "home": -reader.top, "end": 10**9}
        if key.name in steps:
            reader.top += steps[key.name]
        elif key == Key("text", " "):
            reader.top += page
        elif key.name in ("esc", "enter") or key.text in ("v", "q"):
            self._reader = None
        return _SOMETHING

    # What it looks like.

    def lines(self, clock: Clock) -> list[Line]:
        """At most as many as the size has, none wider than it."""
        wide, high = self._size
        if wide < _SMALLEST[0] or high < _SMALLEST[1]:
            too_small: Line = [(cut("? Waits for You: make this window larger", wide), "accent")]
            return [too_small][:high]
        rule: Line = [("─" * wide, "rule")]
        head = [rule, self._bar()]
        if self._question["by_model"]:
            head.append([(" A model wrote this question.", "dim")])
        at = self._focus if self._reader is None else None
        fields = [] if at is None else self._fields_of_page(at)
        has_more = at is not None and self._more_to_read(at, fields) is not None
        foot = [rule, self._status(clock), *self._keys(has_more=has_more)]
        room = high - len(head) - len(foot) - 2
        body = self._read(self._reader, room) if self._reader is not None else self._body(room, fields)
        above = self._scroll(body, room)
        below = len(body.lines) - above - room
        shown = body.lines[above : above + room]
        head.append([(f" ↑ {_lines_more(above)}", "dim")] if above > 0 else [])
        foot.insert(0, [(f" ↓ {_lines_more(below)}", "dim")] if below > 0 else [])
        drawn: list[Line] = [*head, *shown, *foot]
        return [_cleaned(line, wide) for line in drawn]

    def _scroll(self, body: _Body, room: int) -> int:
        most = max(0, len(body.lines) - room)
        if self._reader is not None:
            self._reader.top = top = min(most, max(0, self._reader.top))
            return top
        first, last = body.seen
        if self._focus is None:
            self._scrolled = max(-most, min(0, self._scrolled))
            return most + self._scrolled
        top = max(0, last - room + 1)
        return min(most, top if top <= first else first if last - first < room else top)

    def _bar(self) -> Line:
        where = one_line(self._question["document"])
        parts, passes = _parts_of(self._question["path"])
        where = " › ".join([where, *parts])
        if passes:
            where += f" · pass {passes[0]}" if len(passes) == 1 else f" · passes {', '.join(passes)}"
        tabs = self._tabs() if self._has_review else []
        most = self._size[0] - 2 - _width_of(tabs)
        shown = cut_before(where, most - 2) if most > 12 else ""
        return [(" ", ""), *tabs, (" " * (most - width(shown)), ""), (shown, "dim")]

    def _tabs(self) -> Line:
        pages = self._shown_pages()
        current = None if self._focus is None else self._page_of(self._focus)
        tabs: list[Line] = []
        for number in pages:
            name = cut(self._fields[self._pages[number][0]].get("page", "Questions"), 24)
            is_done = number in self._gone_through and not any(at in self._wrong for at in self._pages[number])
            text = f" {'■' if is_done else '□'} {name} "
            tabs.append([(text, "chosen" if number == current else "done" if is_done else "dim")])
        tabs.append([(" ✓ Submit ", "chosen" if current is None else "")])
        if sum(_width_of(tab) + 1 for tab in tabs) + 4 > self._size[0] - 14:
            at = len(pages) if current is None else pages.index(current)
            tabs = [tabs[at], [(f"{at + 1} of {len(tabs)}", "dim")]]
        line: Line = [("← ", "dim")]
        for tab in tabs:
            line += [*tab, (" ", "")]
        return [*line, ("→", "dim")]

    def _status(self, clock: Clock) -> Line:
        line: Line = [(" ? Waits for You", "accent"), (" · ", "dim"), (_waited(clock.waited_s), "")]
        said: list[Line] = []
        if clock.is_paused is not None:
            said.append([("the run is paused" if clock.is_paused else "other steps go on", "dim")])
        if clock.remaining_ms is not None and clock.stands:
            said.append([("the countdown stands still while you are here", "dim")])
        elif clock.remaining_ms is not None:
            value, problems = default_answer(self._form, places=self._places)
            goes_on: Line = [("this step fails in ", "dim")]
            if not problems:
                given = [value] if self._form["single"] else [each for each in value.values() if each not in (None, [])]
                shown = self._shown_default(value) if len(given) == 1 else "the defaults"
                goes_on = [("goes on with ", "dim"), (cut(shown, 24), ""), (" in ", "dim")]
            said = [[*goes_on, (_left(clock.remaining_ms), "accent")], [("any key stops the clock", "dim")]]
        if clock.stands and len(said) > 1 and _width_of(line) + 6 + sum(map(_width_of, said)) > self._size[0]:
            del said[0]
        for each in said:
            between: Line = [("   ", "")] if len(line) == 3 or (clock.remaining_ms and not clock.stands) else [(" · ", "dim")]
            if _width_of(line) + _width_of(between) + _width_of(each) > self._size[0]:
                break
            line += [*between, *each]
        return line

    def _shown_default(self, value: Any) -> str:
        if self._form["single"]:
            return shown_value(self._fields[0], value)
        return next(
            shown_value(entry, value[entry["name"]]) for entry in self._fields if value[entry["name"]] not in (None, [])
        )

    def _keys(self, *, has_more: bool) -> list[Line]:
        lines: list[Line] = [[(" ", "")]]
        for key, verb in self._hints(has_more=has_more):
            each: Line = [(key, "key"), (f" {verb}", "")]
            before = _width_of(lines[-1])
            if before > 1 and before + 2 + _width_of(each) > self._size[0]:
                lines.append([(" ", "")])
                before = 1
            lines[-1] += [("  ", ""), *each] if before > 1 else each
        return lines

    def _hints(self, *, has_more: bool) -> list[tuple[str, str]]:
        """The keys that do something now. *has_more* if a text isn't shown to its end."""
        stop = ("ctrl+c", self._ctrl_c)
        if self._reader is not None:
            return [("↑↓", "Scroll"), ("space", "Next Part"), ("v", "Back"), stop]
        ends = [stop] if self._ctrl_c_is_as_esc else [("esc", "Later"), stop]
        at = self._focus
        if at is None:
            back = [("shift+tab", "Back")] if self._asked else []
            return [("enter", "Submit" if self._asked else "Go On"), *back, *ends]
        entry, page = self._fields[at], self._on_page(at)
        several = entry["type"] == "array"
        hints: list[tuple[str, str]] = []
        following = self._next(at)
        is_last = following not in page
        if self._is_list(at):
            moves = ("↑↓", "Move")
            if several:
                hints = [moves, *([("space", "Tick")] if self._own_at(at) is None else [])]
                if entry.get("order"):
                    hints.append(("alt+↑↓", "Reorder"))
            else:
                hints = [("enter", "Choose"), moves]
            if self._is_filtered(at) and self._own_at(at) is None:
                hints.append(("a–z", "Filter"))
        elif entry.get("options") is not None:
            hints = [("←→", "Move"), ("space", "Tick")] if several else [("←→", "Change")]
        elif is_switch(entry):
            hints = [("space", "Change")]
        elif entry["type"] in ("integer", "number"):
            hints = [("←→", "Change")]
        if not self._is_list(at) or several:
            goes_on = "Next Field" if self._is_list(at) or not self._has_review else "Next Page"
            if is_last:
                goes_on = "Next Page" if self._has_review else "Submit"
            hints.append(("enter", goes_on))
        if entry.get("format") in ("file", "folder"):
            hints.append(("tab", "Complete"))
        elif following is not None or self._has_review:
            hints.append(("tab", "Next Field" if not is_last else "Next Page"))
        if self._before(at) is not None:
            hints.append(("shift+tab", "Back"))
        if has_more:
            hints.append(("pgdn" if self._takes_text(at) else "v", "Read All"))
        return [*hints, *ends]

    # The page.

    def _read(self, reader: _Reader, room: int) -> _Body:
        del room
        return _Body([[(" │ ", "dim"), (line, "")] for line in _wrapped_once(reader.text, self._size[0] - 4)])

    def _fields_of_page(self, at: int) -> list[_FieldLines]:
        return [self._field_lines(each) for each in self._on_page(at)]

    def _more_to_read(self, at: int, fields: Sequence[_FieldLines]) -> str | None:
        """The text that isn't shown to its end: that of the option at the cursor, else
        that above the form."""
        preview = self._preview(at)
        if preview is not None and len(_wrapped_once(preview, self._preview_width())) > self._most_quoted():
            return preview
        details = self._details(at)
        if details is not None and len(_wrapped_once(details, self._size[0] - 4)) > self._most_of_details(fields):
            return details
        return None

    def _most_of_details(self, fields: Sequence[_FieldLines]) -> int:
        """All the lines that the rest of the form doesn't need."""
        # With the key that shows all of it, as that can take a line of its own.
        around = 6 + bool(self._question["by_model"]) + len(self._keys(has_more=True))
        needed = len(self._above_details()) + 1 + sum(len(lines) for lines, _seen in fields) + len(fields) - 1
        return max(self._most_quoted(), self._size[1] - _LEFT_FREE - around - needed)

    def _details(self, at: int) -> str | None:
        """What stands on the first page."""
        is_first = self._page_of(at) == self._shown_pages()[0]
        text = self._form.get("details", "").strip("\n") if is_first else ""
        return text or None

    def _preview(self, at: int) -> str | None:
        """Of the option at the cursor."""
        if not self._is_list(at) or self._own_at(at) is not None:
            return None
        listed = self._rows(at)
        if not listed:
            return None
        place = listed[min(self._views[at].at, len(listed) - 1)]
        preview = self._fields[at]["options"][place or 0].get("preview", "").strip("\n")
        return preview or None

    def _preview_width(self) -> int:
        wide = self._size[0]
        return wide - wide // 2 - 4 if self._is_preview_beside() else wide - 8

    def _is_preview_beside(self) -> bool:
        return self._size[0] >= 90

    def _most_quoted(self) -> int:
        return max(3, self._size[1] // 4)

    def _quoted(self, text: str, wide: int, most: int, hint: str, before: str) -> list[Line]:
        """*text* with a line at its side, in at most *most* lines."""
        shown = _wrapped_once(text, wide)
        kept = shown if len(shown) <= most else shown[: most - 1]
        lines: list[Line] = [[(before, "dim"), (line, "")] for line in kept]
        if len(kept) < len(shown):
            more = _lines_more(len(shown) - len(kept))
            lines.append([(f"{before}⋯ {more}   ", "dim"), (hint, "key"), (" read all", "")])
        return lines

    def _above_details(self) -> list[Line]:
        """What is wrong, and the title."""
        lines: list[Line] = []
        if self._message is not None:
            lines += [[(f" {line}", "error")] for line in wrapped(self._message, self._size[0] - 2)]
            lines.append([])
        if self._focus is not None and self._page_of(self._focus) == self._shown_pages()[0]:
            is_said = self._form["single"] and self._form["title"] == self._fields[0]["question"]
            if not is_said:
                lines += [[(f" {line}", "bold")] for line in wrapped(self._form["title"], self._size[0] - 2)]
                lines.append([])
        return lines

    def _body(self, room: int, fields: Sequence[_FieldLines]) -> _Body:
        """*fields* are those of the page."""
        body = _Body(self._above_details())
        if self._focus is None:
            self._add_review(body)
            return body
        at = self._focus
        details = self._details(at)
        if details is not None:
            hint = "pgdn" if self._takes_text(at) else "v"
            most = self._most_of_details(fields)
            body.lines += [*self._quoted(details, self._size[0] - 4, most, hint, " │ "), []]
        page = self._on_page(at)
        needed = len(body.lines) + sum(len(lines) for lines, _seen in fields) + len(fields) - 1
        for each, (lines, seen) in zip(page, fields, strict=True):
            if each != page[0] and needed <= room:
                body.lines.append([])
            if each == at:
                start = len(body.lines)
                first = 0 if each == page[0] and start + seen[1] < room else start + seen[0]
                body.seen = first, start + seen[1]
            body.lines += lines
        return body

    def _add_review(self, body: _Body) -> None:
        if not self._asked:
            body.lines.append([(" Nothing has to be answered here.", "")])
        else:
            body.lines += [[(" Your answers", "bold")], []]
        most = self._size[0] * 2 // 5
        labels = [cut(self._fields[at]["question"], most) for at in self._asked]
        column = max([width(label) for label in labels], default=0) + 3
        for at, label in zip(self._asked, labels, strict=True):
            line: Line = [("   ", ""), (label, "dim"), (" " * (column - width(label)), "")]
            why = self._wrong.get(at)
            room = self._size[0] - 4 - column
            if why is not None:
                line.append((cut(_said_of(why), room), "error"))
            else:
                value = self._values[self._fields[at]["name"]]
                line.append((cut(shown_value(self._fields[at], value), room), ""))
            body.lines.append(line)
        body.lines += [[], [(" ❯ Submit", "accent"), ("   the run goes on with this", "dim")]]

    def _label_width(self, at: int) -> int:
        """Of the fields of a page whose value stands beside their question."""
        most = self._size[0] * 2 // 5
        widths = [width(self._fields[each]["question"]) for each in self._on_page(at)]
        return max([12, *(each for each in widths if each <= most)]) + 3

    def _box_width(self) -> int:
        return min(self._size[0] - 5, _MAX_BOX)

    def _field_lines(self, at: int) -> _FieldLines:
        """The lines of a field, and those that have to be seen while it takes the keys."""
        entry = self._fields[at]
        has_keys = at == self._focus
        question = wrapped(entry["question"], self._size[0] - 16)
        if self._is_list(at) and (has_keys or not self._is_filtered(at)):
            lines, seen = self._list_lines(at)
        elif self._is_box(at):
            lines, seen = self._box_lines(at)
        else:
            column = self._label_width(at)
            is_beside = width(entry["question"]) <= column - 3
            room = self._size[0] - 4 - (column if is_beside else 0)
            line = self._value_line(at, room)
            lines, seen = [], (0, 0)
            if is_beside:
                label = entry["question"]
                gap = " " * (column - width(label))
                question = []
                lines = [[*_marked(label, has_keys), (gap, ""), *line]]
            else:
                lines = [[("   ", ""), *line]]
                seen = -len(question), 0
        head: list[Line] = []
        for number, text in enumerate(question):
            if self._is_list(at):
                head.append([(f" {text}", "bold")])
            else:
                head.append(_marked(text, has_keys) if number == 0 else [("   ", ""), (text, "accent" if has_keys else "")])
        if head and entry["required"] and "default" not in entry and len(self._fields) > 1:
            head[-1].append((" (required)", "dim"))
        if self._is_list(at) and head and len(self._on_page(at)) == 1:
            head.append([])
        why = self._wrong.get(at)
        if why is not None and at in self._judged:
            lines += [[(f"   {line}", "error")] for line in wrapped(_said_of(why), self._size[0] - 4)]
            if has_keys and seen[1] == len(lines) - 2:
                seen = seen[0], len(lines) - 1
        if self._views[at].paths:
            shown = "  ".join(self._views[at].paths)
            lines.append([(f"   {cut(shown, self._size[0] - 4)}", "dim")])
        first = 0 if seen[0] <= 0 else len(head) + seen[0]
        return [*head, *lines], (first, len(head) + seen[1])

    def _typed_line(self, text: str, caret: int, room: int, *, has_keys: bool) -> Line:
        """*text* in a box of one line, as far to the left as the caret needs."""
        if not has_keys:
            return [(cut(text, room), "")] if text else [("–", "dim")]
        at_caret = next(iter(clusters(text[caret:])), "")
        behind = text[caret + len(at_caret) :]
        at_caret = at_caret or " "
        most = room - 2 - max(1, width(at_caret))
        before = last_in(text[:caret], most)
        left = most - width(before)
        behind = first_in(behind, left)
        filled = " " * (left - width(behind) + 1)
        return [(f" {before}", "field"), (at_caret, "caret"), (behind + filled, "field")]

    def _value_line(self, at: int, room: int) -> Line:
        entry, draft, view = self._fields[at], self._drafts[at], self._views[at]
        has_keys = at == self._focus
        if self._is_list(at):
            value = self._values.get(entry["name"])
            return [(cut("–" if value in (None, []) else shown_value(entry, value), room), "")]
        if entry.get("options") is not None:
            return self._options_line(at)
        if is_switch(entry):
            shown = {True: " on ", False: " off ", None: " – "}[draft.yes]
            return [(shown, "chosen" if draft.yes else "field")]
        if entry["type"] in ("integer", "number"):
            return self._number_line(at, room)
        if entry.get("format") in ("date", "time", "date-time"):
            line = self._typed_line(draft.text, view.caret, 20, has_keys=has_keys)
            note = _about_date(draft.text.strip(), self._today) if entry["format"] != "time" else ""
            return [*line, (f"  {note}", "dim")] if note else line
        return self._typed_line(draft.text, view.caret, min(room, _MAX_BOX), has_keys=has_keys)

    def _options_line(self, at: int) -> Line:
        entry, draft, view = self._fields[at], self._drafts[at], self._views[at]
        several, has_keys = entry["type"] == "array", at == self._focus
        line: Line = []
        for place, option in enumerate(entry["options"]):
            is_on = place in draft.chosen
            mark = ("■" if is_on else "□") if several else ("●" if is_on else "○")
            is_here = has_keys and place == view.at and (several or is_on)
            line += [(f"{mark} ", "accent" if is_on else "dim")]
            line += [(option["label"], "accent" if is_here else "" if is_on else "dim"), ("   ", "")]
        return line[:-1]

    def _number_line(self, at: int, room: int) -> Line:
        entry, draft, view = self._fields[at], self._drafts[at], self._views[at]
        has_keys = at == self._focus
        line: Line = [("‹ ", "dim")]
        if has_keys:
            wide = min(room - 4, max(8, width(draft.text) + 3))
            line += self._typed_line(draft.text, view.caret, wide, has_keys=True)
        else:
            line.append((cut(draft.text, room - 4) or "–", "bold" if draft.text else "dim"))
        line.append((" ›", "dim"))
        low, high = entry.get("min"), entry.get("max")
        said = _limits(low, high)
        if said and _width_of(line) + 2 + width(said) <= room:
            line.append((f"  {said}", "dim"))
        filled = _filled(self._values.get(entry["name"]), low, high)
        if filled is not None and _width_of(line) + 3 + _SLIDER <= room:
            line += [("   ", ""), ("▰" * filled, "accent"), ("▱" * (_SLIDER - filled), "dim")]
        return line

    def _box_lines(self, at: int) -> tuple[list[Line], tuple[int, int]]:
        entry, draft, view = self._fields[at], self._drafts[at], self._views[at]
        has_keys = at == self._focus
        wide = self._box_width()
        found = _rows_once(draft.text, wide - 2)
        # One more than there is, so that it is seen that there can be more.
        high = min(entry.get("lines", 3), max(3, self._size[1] // 3), max(_FIRST_LINES, len(found) + 1))
        row = _row_of(found, view.caret) if has_keys else 0
        top = max(0, min(row - high // 2, len(found) - high)) if len(found) > high else 0
        lines: list[Line] = []
        for number in range(top, top + high):
            line: Line = [("   ", "")]
            if number >= len(found):
                line.append((" " * wide, "field"))
            else:
                start, end = found[number]
                text = draft.text[start:end].replace("\t", " ")
                shown: Line
                if has_keys and number == row:
                    behind = clusters(text[view.caret - start :])
                    at_caret = behind[0] if behind else " "
                    shown = [
                        (f" {text[: view.caret - start]}", "field"),
                        (at_caret, "caret"),
                        ("".join(behind[1:]), "field"),
                    ]
                else:
                    shown = [(f" {text}", "field")]
                over = _width_of(shown) - wide
                if over > 0:  # Spaces that stand out.
                    last, style = shown[-1]
                    shown[-1] = (last[: max(0, len(last) - over)], style)
                    if shown[-1][0] == "" and _width_of(shown) > wide:
                        shown[0] = (shown[0][0][: wide - 1], "field")
                line += [*shown, (" " * (wide - _width_of(shown)), "field")]
            lines.append(line)
        if has_keys:
            hint: Line = [("   ", ""), ("ctrl+j", "key"), (" new line   ", "dim"), ("ctrl+g", "key")]
            hint.append((" opens your editor", "dim"))
            if len(found) > high:
                hint.append((f"   line {row + 1} of {len(found)}", "dim"))
            elif entry["type"] == "array":
                hint.append(("   one on each line", "dim"))
            lines.append(hint)
        return lines, (0, len(lines) - 1)

    def _list_lines(self, at: int) -> tuple[list[Line], tuple[int, int]]:
        entry, draft, view = self._fields[at], self._drafts[at], self._views[at]
        options, several = entry["options"], entry["type"] == "array"
        has_keys, is_filtered = at == self._focus, self._is_filtered(at)
        listed = self._rows(at)
        cursor = max(0, min(view.at, len(listed) - 1))
        preview = self._preview(at) if has_keys else None
        is_beside = preview is not None and self._is_preview_beside()
        room = self._size[0] // 2 if is_beside else self._size[0]
        lines: list[Line] = []
        if is_filtered:
            line = self._typed_line(view.filter, len(view.filter), 30, has_keys=True)
            fitting = sum(1 for place in listed if place is not None and place < len(options))
            lines += [[("   ", ""), *line, (f"  {fitting} of {len(options)}", "dim")]]
        top = max(0, min(cursor - _MAX_NUMBERED // 2, len(listed) - _MAX_NUMBERED)) if is_filtered else 0
        shown = listed[top : top + _MAX_NUMBERED] if is_filtered else listed
        numbered = not is_filtered and is_numbered(entry)
        seen = 0, 0
        for number, place in enumerate(shown, top):
            is_here = has_keys and number == cursor
            is_on = place is not None and place in draft.chosen
            before = f"{number + 1}. " if numbered else ""
            mark = ("■ " if is_on else "□ ") if several else ""
            start = " ❯ " if is_here else "   "
            style: Style = "accent" if (is_on and not several) or (several and is_here) else ""
            wide = room - 4 - width(before) - width(mark)
            line = [(start, "accent"), (before, style or "dim"), (mark, "accent" if is_on else "dim")]
            begins = len(lines)
            if place is None or place >= len(options):
                own = "" if place is None else draft.own[place - len(options)]
                if is_here:
                    caret = 0 if place is None else min(view.caret, len(own))
                    line += self._typed_line(own, caret, wide, has_keys=True) if own else [
                        (" ", "caret"), ("Type something.", "dim")
                    ]
                else:
                    line.append((cut(own, wide), style) if own else ("Type something.", style))
                lines.append(line)
            else:
                option = options[place]
                label = wrapped(option["label"], wide)
                lines.append([*line, (label[0], style)])
                indent = " " * (3 + width(before) + width(mark))
                lines += [[(indent, ""), (more, style)] for more in label[1:]]
                if "description" in option:
                    lines += [[(indent, ""), (more, "dim")] for more in wrapped(option["description"], wide)]
            if is_here:
                seen = (begins if number > top else 0), len(lines) - 1
        if is_filtered and len(listed) > len(shown):
            lines.append([(f"   ⋯ {len(listed) - len(shown)} more", "dim")])
        if not listed:
            lines.append([("   None of them has that in it.", "dim")])
        if preview is not None:
            hint = "pgdn" if self._takes_text(at) else "v"
            quoted = self._quoted(preview, self._preview_width(), self._most_quoted(), hint, "│ ")
            if is_beside:
                for number, each in enumerate(quoted):
                    if number == len(lines):
                        lines.append([])
                    lines[number] = [*lines[number], (" " * (room - _width_of(lines[number])), ""), *each]
            else:
                begins = seen[1] + 1
                lines[begins:begins] = [[("     ", ""), *each] for each in quoted]
                seen = seen[0], seen[1] + len(quoted)
        return lines, seen


def _first_view(entry: Mapping[str, Any], draft: Draft) -> _View:
    view = _View(caret=len(draft.text))
    options = entry.get("options")
    if options is None:
        return view
    places = list(range(len(options) + len(draft.own)))
    if entry.get("order"):
        places = [*draft.chosen, *(place for place in places if place not in draft.chosen)]
    view.places = places
    if entry["type"] != "array" and draft.chosen:
        view.at = places.index(draft.chosen[0])
        if draft.own:
            view.caret = len(draft.own[0])
    return view


def _is_empty(draft: Draft) -> bool:
    return not draft.text.strip() and not draft.chosen and draft.yes is None


def _marked(text: str, has_keys: bool) -> Line:
    return [(" ❯ ", "accent"), (text, "accent")] if has_keys else [("   ", ""), (text, "")]


def _cleaned(line: Line, wide: int) -> Line:
    """The one way to a terminal: without its control characters, and no wider than it."""
    cleaned: Line = []
    for text, style in line:
        shown = cut(one_line_as_it_is(text), wide)
        wide -= width(shown)
        if shown and wide >= 0:
            cleaned.append((shown, style))
    return cleaned


@lru_cache(maxsize=8)
def _wrapped_once(text: str, wide: int) -> tuple[str, ...]:
    """For a text that can be long, and is drawn again with every key."""
    return tuple(wrapped(text, wide))


@lru_cache(maxsize=8)
def _rows_once(text: str, wide: int) -> tuple[tuple[int, int], ...]:
    """For what is typed, which can be long, too."""
    return tuple(rows(text, wide))


def _width_of(line: Line) -> int:
    return sum(width(text) for text, _style in line)


def _lines_more(count: int) -> str:
    return "1 more line" if count == 1 else f"{count} more lines"


def _said_of(why: str) -> str:
    return "This needs an answer." if why == NEEDS_AN_ANSWER else f"That can't be taken: {why}"


def _row_of(found: Sequence[tuple[int, int]], caret: int) -> int:
    """The line of :func:`~circuitry.ask.cells.rows` in which the *caret* stands."""
    return max(number for number, (start, _end) in enumerate(found) if start <= caret)


def _parts_of(path: str) -> tuple[list[str], list[str]]:
    """The steps in *path* without the document, and the passes that they are in."""
    parts, passes = [], []
    for part in path.split(".")[1:]:
        number = part.removeprefix("iter_")
        if number != part and number.isascii() and number.isdigit():
            passes.append(str(int(number) + 1))
        else:
            parts.append(one_line(part))
    return parts, passes


def _waited(seconds: int) -> str:
    minutes, hours, days = seconds // 60, seconds // 3600, seconds // 86400
    if minutes == 0:
        return f"{seconds}s"
    if hours == 0:
        return f"{minutes}m{seconds % 60:02}s"
    return f"{hours}h{minutes % 60:02}m" if days == 0 else f"{days}d{hours % 24:02}h"


def _left(ms: int) -> str:
    seconds = -(-ms // 1000)
    days, hours, minutes = seconds // 86400, seconds // 3600 % 24, seconds // 60 % 60
    clock = f"{minutes:02}:{seconds % 60:02}"
    if days:
        return f"{days}d {hours:02}:{clock}"
    return f"{hours}:{clock}" if hours else clock


def _limits(low: Any, high: Any) -> str:
    if low is None and high is None:
        return ""
    if high is None:
        return f"at least {json.dumps(low)}"
    return f"at most {json.dumps(high)}" if low is None else f"{json.dumps(low)} to {json.dumps(high)}"


def _is_exact(value: Any) -> bool:
    return isinstance(value, (int, float)) and not isinstance(value, bool) and abs(value) <= _EXACT


def _filled(value: Any, low: Any, high: Any) -> int | None:
    """How much of the slider is behind *value*."""
    if not (_is_exact(low) and _is_exact(high) and low < high):
        return None
    if not _is_exact(value):
        return 0
    share = (float(value) - float(low)) / (float(high) - float(low))
    return max(0, min(_SLIDER, int(share * _SLIDER + 0.5)))


def _next_number(entry: Mapping[str, Any], text: str, by: int) -> str:
    low, high = entry.get("min"), entry.get("max")
    if not text.strip():
        start = low if low is not None else high if high is not None else 0
        return json.dumps(start)
    from .form import answer_of_field

    free = {key: value for key, value in entry.items() if key not in ("min", "max")}
    value, _why = answer_of_field(free, text)
    if not _is_exact(value):
        return text
    value += by
    if low is not None and value < low:
        value = low
    if high is not None and value > high:
        value = high
    return json.dumps(value)


def _about_date(text: str, today: date) -> str:
    """``Wednesday, in 2 days``"""
    day = text[:10]
    if len(day) != 10 or not day.isascii() or day[4] != "-" or day[7] != "-":
        return ""
    digits = day[:4] + day[5:7] + day[8:]
    if not digits.isdigit():
        return ""
    try:
        found = date(int(digits[:4]), int(digits[4:6]), int(digits[6:]))
    except ValueError:
        return ""
    days = (found - today).days
    near = {0: "today", 1: "tomorrow", -1: "yesterday"}.get(days)
    return f"{_WEEKDAYS[found.weekday()]}, {near or (f'in {days} days' if days > 0 else f'{-days} days ago')}"


def _common_start(names: list[str]) -> str:
    first, last = names[0], names[-1]
    same = 0
    while same < min(len(first), len(last)) and first[same] == last[same]:
        same += 1
    return first[:same]


def _edit(text: str, caret: int, key: Key, *, has_lines: bool) -> tuple[str, int] | None:
    """*text* and the caret after *key*, or None if it isn't one for a text."""
    name = key.name
    if name in ("text", "paste") or (name == "newline" and has_lines):
        new = "\n" if name == "newline" else all_lines(key.text.replace("\r\n", "\n").replace("\r", "\n"))
        new = new if has_lines else one_line_as_it_is(new)
        return text[:caret] + new + text[caret:], caret + len(new)
    before, after = clusters(text[:caret]), clusters(text[caret:])
    line_start, line_end = text.rfind("\n", 0, caret) + 1, text.find("\n", caret)
    line_end = len(text) if line_end < 0 else line_end
    back = len(before[-1]) if before else 0
    word = sum(len(cluster) for cluster in _word(list(reversed(before))))
    to = {
        "left": caret - back,
        "right": caret + (len(after[0]) if after else 0),
        "home": line_start,
        "end": line_end,
        "word-left": caret - word,
        "word-right": caret + sum(len(cluster) for cluster in _word(after)),
    }.get(name)
    if to is not None:
        return text, to
    if name == "delete":
        return text[:caret] + "".join(after[1:]), caret
    start = {"backspace": caret - back, "delete-word": caret - word, "delete-line": line_start}.get(name)
    return None if start is None else (text[:start] + text[caret:], start)


def _word(parts: list[str]) -> list[str]:
    """The next word, and the spaces before it."""
    end = 0
    while end < len(parts) and parts[end] in " \n\t":
        end += 1
    while end < len(parts) and parts[end] not in " \n\t":
        end += 1
    return parts[:end]


def name_of(path: str) -> str:
    """The step at *path*, as one knows it."""
    parts, _passes = _parts_of(path)
    return parts[-1] if parts else one_line(path)


def answered(path: str, form: Mapping[str, Any], value: Any, *, source: str | None, wide: int) -> Line:
    """The line that stays of a question: what it came to, and *source* if that isn't
    this terminal."""
    line: Line = [("? ", "accent"), (name_of(path), "bold"), (" → ", "dim")]
    end: Line = [] if source is None else [(f"  from {source}", "dim")]
    room = wide - _width_of(line) - _width_of(end)
    return [*line, (cut(one_line(whole_answer(form, value)), max(room, 10)), ""), *end]


def put_off(path: str, *, how: str | None, is_next: bool = True) -> Line:
    """The line of a question that was put off. *is_next* says if enter shows it again."""
    line: Line = [("? ", "accent"), (name_of(path), "bold"), (" waits for you", "")]
    if is_next:
        line += [("   ", ""), ("enter", "key"), (" Answer", "")]
    return line if how is None else [*line, (f"   {how}", "dim")]
