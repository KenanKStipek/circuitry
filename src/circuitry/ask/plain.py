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
)

#: What takes the default away from a field that needs no answer.
_NOTHING = "-"
_MAX_SHOWN = 80
_NEXT_LINE = "Next line: "
_NUMBER = re.compile(r"[0-9]{1,9}")
_NUMBERS = re.compile(r"[0-9]{1,9}(?:[ ,]+[0-9]{1,9})*")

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
    """*form* is :attr:`~circuitry.ask.form.Form.data`."""

    def __init__(self, form: Mapping[str, Any], *, places: Places | None = None) -> None:
        self._form = form
        self._fields: Sequence[Mapping[str, Any]] = form["fields"]
        self._places = places
        self._answers: dict[str, Any] = {}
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
        is_numbered = _is_numbered(entry)
        for number, option in enumerate(entry.get("options") or [], 1):
            before = f"  {number}. " if is_numbered else "  - "
            about = f": {option['description']}" if "description" in option else ""
            lines.append(f"{before}{option['label']}{about}")
            lines += [f"     {line}".rstrip() for line in option.get("preview", "").splitlines()]
        return "".join(f"{line}\n" for line in lines)

    def _prompt(self, entry: Mapping[str, Any]) -> str:
        on_enter = []
        if self._has_held(entry):
            on_enter.append(f"Enter: {shown_value(entry, self._held(entry))}")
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
        if not _is_numbered(entry):
            return typed
        if entry["type"] != "array":
            option = _option_at(entry, text)
            return typed if option is None else option["value"]
        parts = re.split(r"[ ,]+", text) if _NUMBERS.fullmatch(text) else text.split(",")
        chosen = [(part.strip(), _option_at(entry, part.strip())) for part in parts]
        if all(option is None for _, option in chosen):
            # An option can have a comma in its label.
            return typed
        return [part if option is None else option["value"] for part, option in chosen if part]


def _option_at(entry: Mapping[str, Any], number: str) -> Mapping[str, Any] | None:
    options: Sequence[Mapping[str, Any]] = entry["options"]
    is_one = _NUMBER.fullmatch(number) and 1 <= int(number) <= len(options)
    return options[int(number) - 1] if is_one else None


def _is_numbered(entry: Mapping[str, Any]) -> bool:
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
        if _is_numbered(entry):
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
    if isinstance(value, list):
        return _cut(", ".join(_shown_one(entry, each) for each in value)) or "nothing"
    return "nothing" if value is None else _cut(_shown_one(entry, value))


def _shown_one(entry: Mapping[str, Any], value: Any) -> str:
    for option in entry.get("options") or []:
        if type(option["value"]) is type(value) and option["value"] == value:
            return str(option["label"])
    if isinstance(value, bool):
        return "yes" if value else "no"
    return one_line(as_text(value))


def _cut(text: str) -> str:
    return text if len(text) <= _MAX_SHOWN else f"{text[:_MAX_SHOWN]}…"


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


def answered(form: Mapping[str, Any], value: Any) -> str:
    """The *value* that a form came to, on one line."""
    fields = form["fields"]
    if form["single"]:
        return shown_value(fields[0], value)
    shown = [
        f"{entry['name']}: {shown_value(entry, value[entry['name']])}"
        for entry in fields
        if value.get(entry["name"]) not in (None, [])
    ]
    return "; ".join(shown) or "nothing"
