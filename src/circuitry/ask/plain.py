"""A form as plain text that is answered line by line.

:class:`PlainForm` says what to show and takes the lines that are typed; it writes
and reads nothing itself. It is the form of terminals that can't draw, and of
screen readers: no colour carries a meaning, and no line is drawn over another one.
electricity has a port in ``electricity-ask/src/plain.rs``, letter for letter;
``tests/ask/plain.json`` holds both to the same screens.
"""

from __future__ import annotations

import json
import re
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from typing import Any

from .form import (
    NEEDS_AN_ANSWER,
    Places,
    answer_of_field,
    as_text,
    check_answer,
    default_answer,
    joined,
    one_line,
    shows,
    still_fitting,
)

#: What takes the default away from a field that needs no answer.
_NOTHING = "-"
_MAX_SHOWN = 80
#: How much of each field is in the line that says what a form came to, and how
#: long that line can be.
_MAX_IN_A_LINE = 30
_LINE = 79
_NEXT_LINE = "Next line: "
_NUMBER = re.compile(r"[0-9]{1,9}")
_NUMBER_IN_QUOTES = re.compile(r'"([0-9]{1,9})"')

_WHAT_TO_TYPE = {
    "date": "Date, such as 2026-12-30",
    "time": "Time, such as 14:30",
    "date-time": "Date and time, such as 2026-12-30T14:30",
    "file": "Path of a file",
    "folder": "Path of a folder",
    "string": "Text",
    "integer": "Whole number",
    "number": "Number",
    "boolean": "Yes or no",
    "array": "List, with commas between",
}


@dataclass(frozen=True)
class Reply:
    """What to show after a line, and the whole answer once it is there."""

    text: str
    is_answered: bool = False
    answer: Any = None


class PlainForm:
    """*form* is :attr:`~circuitry.ask.form.Form.data`. *filled_in* is an answer to it as
    it was before it changed: what still fits needs no answer again."""

    def __init__(self, form: Mapping[str, Any], *, places: Places | None = None, filled_in: Any = None) -> None:
        self._form = form
        self._fields: Sequence[Mapping[str, Any]] = form["fields"]
        self._places = places
        self._answers = still_fitting(form, filled_in, places=places)
        #: The lines so far of a text that has several.
        self._lines: list[str] = []
        self._page: str | None = None
        #: The field that is asked, or None for the look at all answers.
        self._current = self._next()

    def asked(self) -> str:
        """What is asked now. Above the first one belongs :func:`introduction`."""
        if self._current is None:
            return self._all_answers()
        typed = "".join(f"{line}\n" for line in self._lines)
        return f"{self._question(self._current)}{typed}{self._prompt(self._current)}"

    def take(self, line: str) -> Reply:
        """The next *line* that was typed, without its line break."""
        if self._current is None:
            return self._take_for_all(line)
        entry = self._current
        if entry.get("lines", 1) > 1 and line.endswith("\\"):
            self._lines.append(line[:-1])
            return Reply(_NEXT_LINE)
        typed = "\n".join([*self._lines, line])
        self._lines = []
        no_option = _no_such_number(entry, typed.strip())
        if no_option is not None:
            return Reply(f"{no_option}\n{self._prompt(entry)}")
        value, why = answer_of_field(entry, self._meant(entry, typed), places=self._places)
        if why is not None:
            said = "This needs an answer." if why == NEEDS_AN_ANSWER else f"That can't be taken: {why}"
            return Reply(f"{said}\n{self._prompt(entry)}")
        self._answers[entry["name"]] = value
        return self._go_on()

    def refused(self, why: str) -> str:
        """The run hasn't taken the answer."""
        self._current = None
        return f"The answer can't be taken: {why}\n{self._all_answers()}"

    def _go_on(self) -> Reply:
        self._current = self._next()
        if self._current is None:
            return self._done() if len(self._shown()) < 2 else Reply(self._all_answers())
        return Reply(self.asked())

    def _done(self) -> Reply:
        answer: Any = {entry["name"]: self._answers[entry["name"]] for entry in self._shown()}
        if self._form["single"]:
            answer = answer["value"]
        _value, problems = check_answer(self._form, answer, places=self._places)
        if problems:
            return Reply(self.refused(joined(problem.sentence() for problem in problems)))
        return Reply("", is_answered=True, answer=answer)

    def _walk(self) -> tuple[list[Mapping[str, Any]], Mapping[str, Any] | None]:
        """The fields that are shown and have an answer, up to the first without one,
        and that one."""
        values: dict[str, Any] = {}
        shown: list[Mapping[str, Any]] = []
        for entry in self._fields:
            name, when = entry["name"], entry.get("when")
            values[name] = None
            if when is not None and not shows(when, values):
                continue
            if name not in self._answers:
                return shown, entry
            values[name] = self._answers[name]
            shown.append(entry)
        return shown, None

    def _next(self) -> Mapping[str, Any] | None:
        return self._walk()[1]

    def _shown(self) -> list[Mapping[str, Any]]:
        return self._walk()[0]

    # What is shown.

    def _question(self, entry: Mapping[str, Any]) -> str:
        lines = [""]
        page = entry.get("page")
        if page is not None and page != self._page:
            lines += [page, ""]
        self._page = page
        lines.append(entry["question"])
        numbered = is_numbered(entry)
        for number, option in enumerate(entry.get("options") or [], 1):
            before = f"  {number}. " if numbered else "  - "
            about = f": {option['description']}" if "description" in option else ""
            lines.append(f"{before}{option['label']}{about}")
            lines += [f"     {line}".rstrip() for line in option.get("preview", "").splitlines()]
        return "".join(f"{line}\n" for line in lines)

    def _prompt(self, entry: Mapping[str, Any]) -> str:
        on_enter = []
        if self._has_held(entry):
            on_enter.append(f"Enter: {_set_off(shown_value(entry, self._held(entry)))}")
            if not entry["required"]:
                on_enter.append(f"{_NOTHING}: nothing")
        elif not entry["required"]:
            on_enter.append("Enter: nothing")
        end = f" ({', '.join(on_enter)})" if on_enter else ""
        return f"{_what_to_type(entry)}{end}: "

    def _all_answers(self) -> str:
        shown = self._shown()
        if not shown:
            return "\nNothing has to be answered here.\nEnter goes on: "
        lines = ["", "Your answers:"]
        for number, entry in enumerate(shown, 1):
            question, value = entry["question"], shown_value(entry, self._answers[entry["name"]])
            between = " " if question.endswith(("?", ":")) else ": "
            lines.append(f"  {number}. {question}{between}{value}")
        return "".join(f"{line}\n" for line in lines) + self._prompt_for_all()

    def _prompt_for_all(self) -> str:
        return "Enter sends them, and a number changes that one: "

    def _take_for_all(self, line: str) -> Reply:
        shown, typed = self._shown(), line.strip()
        if not typed or not shown:
            return self._done()
        number = int(typed) if _NUMBER.fullmatch(typed) else 0
        if not 1 <= number <= len(shown):
            return Reply(f"That isn't one of the numbers.\n{self._prompt_for_all()}")
        self._current = shown[number - 1]
        return Reply(self.asked())

    # What is meant.

    def _has_held(self, entry: Mapping[str, Any]) -> bool:
        return entry["name"] in self._answers or "default" in entry

    def _held(self, entry: Mapping[str, Any]) -> Any:
        """What counts if nothing is typed."""
        return self._answers.get(entry["name"], entry.get("default"))

    def _meant(self, entry: Mapping[str, Any], typed: str) -> Any:
        text = typed.strip()
        if not text:
            return self._held(entry)
        if text == _NOTHING and self._has_held(entry) and not entry["required"]:
            return None
        if not is_numbered(entry):
            return typed
        if entry["type"] != "array":
            meant = _meant_by(entry, text)
            return typed if meant == text else meant
        numbers = _numbers_in(text)
        parts = [part.strip() for part in text.split(",") if part.strip()] if numbers is None else numbers
        each = [_meant_by(entry, part) for part in parts]
        # An option can have a comma in its label.
        return typed if each == parts else each


def _numbers_in(text: str) -> list[str] | None:
    """If *text* is nothing but numbers, with commas or spaces between, those."""
    parts = [part for part in re.split(r"[ ,]+", text) if part]
    return parts if all(_NUMBER.fullmatch(part) for part in parts) else None


def _no_such_number(entry: Mapping[str, Any], text: str) -> str | None:
    """What to say if *text* has a number that no option has: a slip, also where an
    answer of one's own is allowed."""
    if not is_numbered(entry) or (entry["type"] != "array" and not _NUMBER.fullmatch(text)):
        return None
    for number in _numbers_in(text) or []:
        if _option_at(entry, number) is None:
            own = " An answer of your own that is a number goes in quotes." if entry.get("other") else ""
            return f"There is no {number}: the numbers go from 1 to {len(entry['options'])}.{own}"
    return None


def _meant_by(entry: Mapping[str, Any], text: str) -> Any:
    """The value of the option with the number *text*, or a number of one's own
    without its quotes, or *text*."""
    option, own = _option_at(entry, text), _NUMBER_IN_QUOTES.fullmatch(text)
    if option is not None:
        return option["value"]
    return text if own is None else own[1]


def _option_at(entry: Mapping[str, Any], number: str) -> Mapping[str, Any] | None:
    options: Sequence[Mapping[str, Any]] = entry["options"]
    is_one = _NUMBER.fullmatch(number) and 1 <= int(number) <= len(options)
    return options[int(number) - 1] if is_one else None


def is_numbered(entry: Mapping[str, Any]) -> bool:
    """If its options have numbers. They have none if one could be meant by itself."""
    options = entry.get("options")
    return options is not None and not any(
        _NUMBER.fullmatch(text.strip())
        for option in options
        for text in (as_text(option["value"]), option["label"])
    )


def _what_to_type(entry: Mapping[str, Any]) -> str:
    kind = entry["type"]
    several = kind == "array"
    if entry.get("options") is not None:
        if is_numbered(entry):
            what = "Numbers or names, with commas between" if several else "Number or name"
        else:
            what = "Some of them, with commas between" if several else "One of them"
        if entry.get("order"):
            what += ", in your order"
        if entry.get("other"):
            what += ", or an answer of your own"
    elif entry.get("lines", 1) > 1:
        what = "Text, with \\ at the end of a line for another one"
    else:
        what = _WHAT_TO_TYPE[entry.get("format", kind)]
    low, high = (json.dumps(entry[key]) if key in entry else None for key in ("min", "max"))
    if low is None and high is None:
        return what
    if low == high:
        return f"{what}, {low}{' of them' if several else ''}"
    if low is not None and high is not None:
        return f"{what}, {low} to {high}"
    return f"{what}, at least {low}" if high is None else f"{what}, at most {high}"


def shown_value(entry: Mapping[str, Any], value: Any) -> str:
    """The *value* of the field *entry* on one line, as its options name it."""
    return _cut(_whole_value(entry, value), _MAX_SHOWN)


def _whole_value(entry: Mapping[str, Any], value: Any) -> str:
    if isinstance(value, list):
        each = [_shown_one(entry, one) for one in value]
        # A comma doesn't show where a sentence, or an entry with commas, ends.
        return ("; " if any(char in one for one in each for char in " ,.") else ", ").join(each) or "nothing"
    return "nothing" if value is None else _shown_one(entry, value)


def _set_off(text: str) -> str:
    """*text* inside of a sentence: in quotes, unless it is one word."""
    is_word = all(char.isalnum() or not char.isascii() for char in text)
    return text if is_word else f'"{text}"'


def _shown_one(entry: Mapping[str, Any], value: Any) -> str:
    for option in entry.get("options") or []:
        if type(option["value"]) is type(value) and option["value"] == value:
            return str(option["label"])
    if isinstance(value, bool):
        return "yes" if value else "no"
    return one_line(as_text(value))


def _cut(text: str, most: int) -> str:
    return text if len(text) <= most else f"{text[:most]}…"


def introduction(question: Mapping[str, Any], *, how: str, places: Places | None = None) -> str:
    """What stands above the form of *question*, which is what ``question.json`` has.
    *how* says what else can be done than to answer."""
    form = question["form"]
    head = [f"{one_line(question['document'])} asks at {question['path']}:"]
    if question["by_model"]:
        head.append("A model wrote this question.")
    if not form["single"] or form["title"] != form["fields"][0]["question"]:
        head.append(form["title"])
    blocks = ["\n".join(head)]
    if "details" in form:
        blocks.append(form["details"].strip("\n"))
    if "countdown_ms" in question:
        _value, problems = default_answer(form, places=places)
        ends = "this step fails" if problems else "the defaults count"
        after = duration(question["countdown_ms"])
        how = (
            f"Without an answer, {ends} in {after}. "
            f"Each line that you type stops the clock for 5 minutes.\n{how}"
        )
    blocks.append(how)
    return "".join(f"\n{block}\n" for block in blocks)


def duration(ms: int) -> str:
    """*ms* as ``countdown`` is written: ``1h30m``."""
    seconds = -(-ms // 1000)
    parts = [(seconds // 86400, "d"), (seconds // 3600 % 24, "h"), (seconds // 60 % 60, "m"), (seconds % 60, "s")]
    return "".join(f"{count}{unit}" for count, unit in parts if count) or "0s"


def has_its_answer(path: str, form: Mapping[str, Any], value: Any, *, source: str | None = None) -> str:
    """The line that says what the question of the step at *path* came to: its
    *value*, and *source* if that isn't this terminal."""
    shown = whole_answer(form, value)
    where = "" if source is None else f" from {source}"
    before = f"{path} has its answer{where}: "
    # Some of it, after a path that is too long for that line.
    return before + _cut(shown, max(_LINE - len(before), _MAX_IN_A_LINE))


def whole_answer(form: Mapping[str, Any], value: Any) -> str:
    """The *value* that a form came to, as the line that stays of it has it."""
    fields = form["fields"]
    if form["single"]:
        return _whole_value(fields[0], value)
    each = [
        f"{entry['name']}: {_cut(_whole_value(entry, value[entry['name']]), _MAX_IN_A_LINE)}"
        for entry in fields
        if value.get(entry["name"]) not in (None, [])
    ]
    return "; ".join(each) or "nothing"
