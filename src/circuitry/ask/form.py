"""The form of an ``ask`` step: its check, the form as data, and its answers.

Nothing here reads or writes: a file that an answer names is looked for through
:class:`Places`. electricity's crate ``electricity-ask`` is a port of this
module, message for message; ``tests/ask/forms.json`` holds both to the same
forms, values and words.
"""

from __future__ import annotations

import json
import math
import re
from collections.abc import Callable, Iterable, Mapping, Sequence
from dataclasses import dataclass, field
from datetime import date
from typing import Any, Literal, Protocol

from ..core.cel_eval import (
    CelError,
    evaluate_cel_names,
    free_identifiers,
    validate_cel_syntax,
)
from ..core.document_check import only_close_name
from ..core.interface_inputs import _coerce

FORM_KEYS = ("title", "details", "countdown", "question", "fields")
FIELD_KEYS = (
    "question",
    "type",
    "options",
    "other",
    "order",
    "lines",
    "min",
    "max",
    "format",
    "default",
    "required",
    "when",
    "page",
)
#: The keys that need other fields around them.
_ONLY_IN_FIELDS = ("when", "page")
OPTION_KEYS = ("value", "label", "description", "preview")
TYPES = ("string", "integer", "number", "boolean", "array")
FORMATS = ("date", "time", "date-time", "file", "folder")
#: What somebody writes who wants a field for a password.
_SECRET_WORDS = frozenset(
    {"password", "passphrase", "secret", "token", "credential", "credentials", "api-key", "api_key", "pin"}
)

MAX_FIELDS = 100
MAX_OPTIONS = 1000
MAX_LINES = 50
MAX_TEXT = 200_000
#: What ``countdown: true`` stands for.
DEFAULT_COUNTDOWN_MS = 3_600_000
_MAX_COUNTDOWN_MS = 365 * 86_400_000
#: How many options a message names.
_NAMED_OPTIONS = 10
#: A longer word gets no "Did you mean".
_MAX_MISSPELLED = 100

_NAME = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")
_DURATION = re.compile(r"(?:([0-9]{1,9})d)?(?:([0-9]{1,9})h)?(?:([0-9]{1,9})m)?(?:([0-9]{1,9})s)?")
_NUMBER = re.compile(r"[0-9]+(?:\.[0-9]+)?")
_DATE = re.compile(r"([0-9]{4})-([0-9]{2})-([0-9]{2})")
_TIME = re.compile(r"([0-9]{2}):([0-9]{2})")
#: Words of CEL that one of the two parsers takes for a name.
_CEL_WORDS = frozenset(
    ["as", "break", "const", "continue", "else", "false", "for", "function", "if", "import", "in", "let", "loop", "namespace", "null", "package", "return", "true", "var", "void", "while"]
)
#: The characters that turn the direction of a text.
_DIRECTION = frozenset(
    "\u061c\u200e\u200f\u202a\u202b\u202c\u202d\u202e\u2066\u2067\u2068\u2069"
)

NEEDS_AN_ANSWER = "needs an answer"
_QUOTES = "put quotes around it"
_YES_AND_NO = "YAML reads yes, no, on and off as true and false"


@dataclass(frozen=True)
class Problem:
    """A mistake. *at* is its place in the params (``fields.what.options[1].value``),
    or the name of a field for an answer; empty for the whole of it. *key* is
    set if the mistake is the key itself, and *meant* if it is a misspelling."""

    at: str
    message: str
    key: str | None = None
    meant: str | None = None

    def sentence(self, root: str = "") -> str:
        """*root* is what the place is in: ``params`` for a form."""
        place = f"{root}.{self.at}" if root and self.at else root or self.at
        return f"{place}: {self.message}" if place else self.message


def joined(sentences: Iterable[str]) -> str:
    """Several of them as one."""
    *before, last = sentences
    return "; ".join([*(sentence.removesuffix(".") for sentence in before), last])


class Places(Protocol):
    """Where the paths of a ``format: file`` or ``folder`` lead to."""

    def kind(self, path: str) -> Literal["file", "folder"] | None:
        """What is at *path*, from the folder that the run works in."""

    def home(self) -> str | None: ...

    def inside(self, folder: str) -> list[tuple[str, bool]]:
        """The names in *folder*, each with whether it is a folder itself."""


@dataclass(frozen=True)
class Form:
    """*data* is all that a place which shows the question needs."""

    data: dict[str, Any]
    countdown_ms: int | None = None


@dataclass(frozen=True)
class Reading:
    """*form* is there if there are no problems and nothing was left open."""

    form: Form | None
    problems: list[Problem]
    #: The fields that surely have no default, so nobody else can answer them.
    #: Only looked for if there are no problems.
    without_default: list[str] = field(default_factory=list)


class _Open:
    """A value that is only known when the step runs."""


_OPEN = _Open()


def _never(value: Any) -> bool:
    del value
    return False


class _Bad(Exception):
    """Why a value isn't an answer to its field."""


# --- Texts ---------------------------------------------------------------


def one_line(text: str) -> str:
    """*text* as it may be shown on one line."""
    kept = []
    for char in text:
        if char in "\r\n\t\u2028\u2029":
            kept.append(" ")
        elif not _hidden_control(char):
            kept.append(char)
    return "".join(kept).strip(" ")


def several_lines(text: str) -> str:
    """*text* as it may be shown over several lines, and not too long."""
    text = all_lines(text)
    if len(text) <= MAX_TEXT:
        return text
    return f"{text[:MAX_TEXT]}\n… and {len(text) - MAX_TEXT} more characters"


def all_lines(text: str) -> str:
    """All of *text*, without its control characters."""
    text = text.replace("\r\n", "\n").replace("\u2028", "\n").replace("\u2029", "\n")
    return "".join(char for char in text if char in "\n\t" or not _hidden_control(char))


def _hidden_control(char: str) -> bool:
    return char < " " or "\x7f" <= char <= "\x9f" or char in _DIRECTION


def _blank(value: Any) -> bool:
    return value is None or (isinstance(value, str) and not value.strip())


def _quoted(text: str) -> str:
    return repr(text if len(text) <= 80 else text[:80] + "…")


def as_text(value: Any) -> str:
    """An option's value, as its label shows it."""
    return value if isinstance(value, str) else json.dumps(value)


def _shown(value: Any) -> str:
    return _quoted(value) if isinstance(value, str) else json.dumps(value)


def _what_it_is(value: Any) -> str:
    if value is None:
        return "nothing"
    if isinstance(value, bool):
        return json.dumps(value)
    if isinstance(value, (int, float)):
        return "a number"
    if isinstance(value, str):
        return "a text"
    if isinstance(value, list):
        return "a list"
    if isinstance(value, dict):
        return "a mapping"
    if isinstance(value, date):
        return "a date"
    return "something else"


def _not_a_text(value: Any) -> str:
    """The end of a sentence about *value*, which should be a text."""
    said = f"must be a text, not {_what_it_is(value)}"
    if isinstance(value, bool):
        return f"{said}: {_QUOTES} ({_YES_AND_NO})"
    if isinstance(value, (int, float, date)):
        return f"{said}: {_QUOTES}"
    return said


def _type_of(value: Any) -> str | None:
    if isinstance(value, bool):
        return "boolean"
    if isinstance(value, int):
        return "integer"
    if isinstance(value, float):
        return "number"
    if isinstance(value, str):
        return "string"
    return None


def _did_you_mean(name: str, known: Sequence[str]) -> tuple[str, str | None]:
    looked_for = len(name) <= _MAX_MISSPELLED and name not in known
    meant = only_close_name(name, known) if looked_for else None
    return (f" Did you mean '{meant}'?" if meant else ""), meant


# --- The form ------------------------------------------------------------


def read_form(
    params: Mapping[Any, Any],
    *,
    step: str,
    is_open: Callable[[Any], bool] = _never,
    more_to_come: bool = False,
    places: Places | None = None,
) -> Reading:
    """The form of an ``ask`` step with these *params*.

    *is_open* says of a value that it is only known when the step runs. What
    depends on such a value isn't checked; the rest is. *more_to_come* if
    ``params_json`` may add keys. Without *places*, no file is looked for.
    """
    reader = _Reader(is_open, places)
    form = reader.form(params, step=step, more_to_come=more_to_come)
    if reader.problems:
        return Reading(None, reader.problems)
    without = [] if more_to_come or form is None else _without_default(form["fields"])
    if reader.left_open or more_to_come or form is None:
        return Reading(None, [], without)
    return Reading(Form(form, reader.countdown_ms), [], without)


class _Reader:
    def __init__(self, is_open: Callable[[Any], bool], places: Places | None) -> None:
        self._is_open = is_open
        self._places = places
        self.problems: list[Problem] = []
        self.left_open = False
        self.countdown_ms: int | None = None

    def wrong(self, at: str, message: str) -> None:
        self.problems.append(Problem(at, message))

    def look(self, value: Any) -> Any:
        if self._is_open(value):
            self.left_open = True
            return _OPEN
        return value

    def form(self, params: Mapping[Any, Any], *, step: str, more_to_come: bool) -> dict[str, Any] | None:
        single = "fields" not in params or params["fields"] is None
        beside = [key for key in FIELD_KEYS[1:] if key not in _ONLY_IN_FIELDS]
        known = [*FORM_KEYS, *beside] if single else FORM_KEYS
        self._keys(params, known, "", elsewhere=_ONLY_IN_FIELDS if single else FIELD_KEYS)
        question = params.get("question")
        if not single and question is not None:
            self.problems.append(Problem("", "takes 'question' or 'fields', not both", key="question"))
            return None
        if single and question is None:
            if not more_to_come:
                self.wrong("", "needs a 'question', or 'fields' for a whole form")
            return None

        title = self._line(params, "title", "")
        details = self._text(params, "details", "")
        self._countdown(params.get("countdown"))
        if single:
            shown = self._line(params, "question", "")
            if shown is None and not self._known_problem("question"):
                self.wrong("question", "is empty")
            field_data = self._field(params, "value", "", shown, None)
            fields = [field_data] if field_data is not None else []
            title = title if title is not None else shown
        else:
            title = title if title is not None else step
            fields = self._fields(self.look(params["fields"]))
        if self.problems:
            return None
        data: dict[str, Any] = {"title": title}
        if details is not None:
            data["details"] = details
        data["single"] = single
        data["fields"] = fields
        return data

    def _known_problem(self, at: str) -> bool:
        return any(problem.at == at for problem in self.problems)

    def _keys(
        self, given: Mapping[Any, Any], known: Sequence[str], at: str, *, elsewhere: Sequence[str] = ()
    ) -> None:
        for key in given:
            if not isinstance(key, str):
                self.problems.append(Problem(at, f"has a key that isn't a text: {_QUOTES}"))
            elif key in elsewhere and key not in known:
                self.problems.append(
                    Problem(at, f"'{key}' belongs to a field in 'fields', not here", key=key)
                )
            elif key not in known:
                hint, meant = _did_you_mean(key, known)
                self.problems.append(
                    Problem(at, f"unknown key {_quoted(key)}.{hint}", key=key, meant=meant)
                )

    def _line(self, given: Mapping[Any, Any], key: str, at: str) -> Any:
        return self._shown_text(given, key, at, one_line)

    def _text(self, given: Mapping[Any, Any], key: str, at: str) -> Any:
        return self._shown_text(given, key, at, several_lines)

    def _shown_text(
        self, given: Mapping[Any, Any], key: str, at: str, clean: Callable[[str], str]
    ) -> Any:
        value = self.look(given.get(key))
        if value is None or value is _OPEN:
            return value
        if not isinstance(value, str):
            self.wrong(_inside(at, key), _not_a_text(value))
            return None
        shown = clean(value)
        return shown if shown.strip() else None

    def _switch(self, given: Mapping[Any, Any], key: str, at: str, otherwise: bool) -> Any:
        value = self.look(given.get(key))
        if value is None:
            return otherwise
        if value is not _OPEN and not isinstance(value, bool):
            self.wrong(_inside(at, key), f"must be true or false, not {_what_it_is(value)}")
            return otherwise
        return value

    def _countdown(self, value: Any) -> None:
        value = self.look(value)
        if value is None or value is _OPEN or value is False:
            return
        if value is True:
            self.countdown_ms = DEFAULT_COUNTDOWN_MS
            return
        how = "write it with a unit, such as 90s, 20m, 2h, 1d or 1h30m, or true for an hour"
        if isinstance(value, (int, float)):
            self.wrong("countdown", f"is a number without a unit: {how}")
            return
        if not isinstance(value, str):
            self.wrong("countdown", f"must be a time, not {_what_it_is(value)}: {how}")
            return
        text = value.strip()
        if text in ("", "false"):
            return
        if text == "true":
            self.countdown_ms = DEFAULT_COUNTDOWN_MS
            return
        if _NUMBER.fullmatch(text):
            self.wrong("countdown", f"is a number without a unit: {how}")
            return
        found = _DURATION.fullmatch(text)
        if found is None:
            self.wrong("countdown", f"{_quoted(text)} isn't a time: {how}")
            return
        days, hours, minutes, seconds = (int(part or 0) for part in found.groups())
        ms = (((days * 24 + hours) * 60 + minutes) * 60 + seconds) * 1000
        if ms == 0:
            self.wrong("countdown", "must be longer than nothing; false means none")
        elif ms > _MAX_COUNTDOWN_MS:
            self.wrong("countdown", "can't be longer than 365 days")
        else:
            self.countdown_ms = ms

    def _fields(self, given: Any) -> list[dict[str, Any]]:
        if given is _OPEN:
            return []
        if not isinstance(given, dict):
            self.wrong("fields", f"must be a mapping of names to fields, not {_what_it_is(given)}")
            return []
        if not 1 <= len(given) <= MAX_FIELDS:
            self.wrong("fields", f"must have 1 to {MAX_FIELDS} fields, not {len(given)}")
            return []
        fields: list[dict[str, Any]] = []
        names: list[str] = []
        for name, written in given.items():
            if not isinstance(name, str):
                self.wrong("fields", f"has a name that isn't a text: {_QUOTES}")
                continue
            if not _NAME.fullmatch(name):
                self.problems.append(
                    Problem(
                        "fields",
                        f"{_quoted(name)} can't be the name of a field: "
                        "use letters, digits and _, and no digit at the start",
                        key=name,
                    )
                )
                continue
            at = f"fields.{name}"
            field_params = self.look({} if written is None else written)
            if isinstance(field_params, dict):
                self._keys(field_params, FIELD_KEYS, at)
                shown = self._line(field_params, "question", at)
                read = self._field(field_params, name, at, shown, names)
                if read is not None:
                    fields.append(read)
            elif field_params is _OPEN:
                fields.append({"name": name, "when": _OPEN})
            else:
                self.wrong(at, f"must be a mapping, not {_what_it_is(field_params)}")
            names.append(name)
        return fields

    def _field(
        self, given: Mapping[Any, Any], name: str, at: str, question: Any, before: Sequence[str] | None
    ) -> dict[str, Any] | None:
        """*before* are the names of the fields before it, ``None`` for the
        one field of a ``question``."""
        wrong_before = len(self.problems)
        options = self._options(given, at)
        kind = self._type(given, options, at)
        read: dict[str, Any] = {
            "name": name,
            "question": question if question is not None else name,
            "type": kind,
        }
        if options is not None:
            read["options"] = options
        self._switches(given, read, at)
        self._limits(given, read, at)
        self._format(given, read, at)
        required = self._switch(given, "required", at, True)
        read["required"] = required
        when = None if before is None else self._when(given, before, at)
        # Only a default for which all is known can be checked.
        if len(self.problems) == wrong_before:
            self._default(given, read, at)
        if when is not None:
            read["when"] = when
        page = None if before is None else self._line(given, "page", at)
        if page is not None:
            read["page"] = page
        return read if len(self.problems) == wrong_before else None

    def _options(self, given: Mapping[Any, Any], at: str) -> Any:
        options = self.look(given.get("options"))
        if options is None or options is _OPEN:
            return options
        at = _inside(at, "options")
        if not isinstance(options, list):
            self.wrong(at, f"must be a list, not {_what_it_is(options)}")
            return _OPEN
        if not 1 <= len(options) <= MAX_OPTIONS:
            self.wrong(at, f"must have 1 to {MAX_OPTIONS} options, not {len(options)}")
            return _OPEN
        read = [self._option(option, f"{at}[{index}]") for index, option in enumerate(options)]
        self._one_type(read, at)
        seen: dict[tuple[str | None, str], int] = {}
        for index, option in enumerate(read):
            value = option["value"]
            if value is _OPEN:
                continue
            first = seen.setdefault((_type_of(value), as_text(value)), index)
            if first != index:
                self.wrong(
                    self._value_at(options, at, index),
                    f"{_shown(value)} is there twice: it is also options[{first}]",
                )
        return read

    def _value_at(self, options: list[Any], at: str, index: int) -> str:
        return f"{at}[{index}].value" if isinstance(options[index], dict) else f"{at}[{index}]"

    def _option(self, given: Any, at: str) -> dict[str, Any]:
        value: Any
        given = self.look(given)
        if given is _OPEN:
            return {"value": _OPEN, "label": _OPEN}
        if not isinstance(given, dict):
            value = self._option_value(given, at)
            return {"value": value, "label": self._label_of(value)}
        self._keys(given, OPTION_KEYS, at)
        if given.get("value") is None:
            self.wrong(at, "needs a 'value'")
            value = _OPEN
        else:
            value = self._option_value(self.look(given["value"]), _inside(at, "value"))
        label = self._line(given, "label", at)
        read = {"value": value, "label": label if label is not None else self._label_of(value)}
        description = self._line(given, "description", at)
        if description is not None:
            read["description"] = description
        preview = self._text(given, "preview", at)
        if preview is not None:
            read["preview"] = preview
        return read

    def _label_of(self, value: Any) -> Any:
        return value if value is _OPEN else one_line(as_text(value))

    def _option_value(self, value: Any, at: str) -> Any:
        if value is _OPEN:
            return value
        if _type_of(value) is None:
            hint = f": {_QUOTES}" if isinstance(value, date) else ""
            self.wrong(at, f"must be a text, a number, true or false, not {_what_it_is(value)}{hint}")
        elif isinstance(value, str) and not value.strip():
            self.wrong(at, "is empty")
        elif isinstance(value, float) and not math.isfinite(value):
            self.wrong(at, "must be a number that has an end")
        else:
            return value
        return _OPEN

    def _one_type(self, options: list[dict[str, Any]], at: str) -> None:
        types = [_type_of(option["value"]) for option in options if option["value"] is not _OPEN]
        if set(types) <= {"integer", "number"} or len(set(types)) <= 1:
            return
        if set(types) == {"string", "boolean"}:
            self.wrong(
                at,
                "has both texts and true or false: put quotes around all of them, "
                f"such as 'yes' and 'no' ({_YES_AND_NO})",
            )
        else:
            self.wrong(at, "must all be of one type: all texts, all numbers, or true and false")

    def _type(self, given: Mapping[Any, Any], options: Any, at: str) -> Any:
        kind = self.look(given.get("type"))
        here = _inside(at, "type")
        of_options = _type_of_options(options)
        if kind is _OPEN:
            return _OPEN
        if kind is None:
            return of_options or "string"
        if not isinstance(kind, str):
            self.wrong(here, f"must be one of {', '.join(TYPES)}, not {_what_it_is(kind)}")
            return _OPEN
        if kind not in TYPES:
            if self._asks_for_a_secret(kind, here):
                return _OPEN
            hint, _ = _did_you_mean(kind, TYPES)
            self.wrong(here, f"{_quoted(kind)} isn't one of {', '.join(TYPES)}.{hint}")
            return _OPEN
        fits = (
            kind == "array"
            or of_options in (None, _OPEN, kind)
            or (kind == "number" and of_options == "integer")
        )
        if not fits:
            why = f" ({_YES_AND_NO}: {_QUOTES})" if of_options == "boolean" else ""
            self.wrong(here, f"is {kind}, but the options are of type {of_options}{why}")
            return _OPEN
        return kind

    def _asks_for_a_secret(self, word: str, at: str) -> bool:
        if word.strip().lower() not in _SECRET_WORDS:
            return False
        self.wrong(
            at,
            f"there is no {_quoted(word)}, because answers are saved with the run: "
            "put a secret in runtime.secrets",
        )
        return True

    def _switches(self, given: Mapping[Any, Any], read: dict[str, Any], at: str) -> None:
        options, kind = read.get("options"), read["type"]
        other = self._switch(given, "other", at, False)
        if given.get("other") is not None and options is None:
            self.wrong(_inside(at, "other"), "needs 'options' to stand beside")
        elif other is not False:
            read["other"] = other
        order = self._switch(given, "order", at, False)
        if given.get("order") is not None and (options is None or kind not in ("array", _OPEN)):
            self.wrong(_inside(at, "order"), "is only for 'type: array' with 'options'")
        elif order is not False:
            read["order"] = order

    def _limits(self, given: Mapping[Any, Any], read: dict[str, Any], at: str) -> None:
        kind = read["type"]
        lines = self._number(given, "lines", at, whole=True)
        if lines is not None:
            if kind not in ("string", _OPEN) or read.get("options") is not None:
                self.wrong(_inside(at, "lines"), "is only for a text without 'options'")
            elif lines is not _OPEN and not 1 <= lines <= MAX_LINES:
                self.wrong(_inside(at, "lines"), f"must be 1 to {MAX_LINES}, not {json.dumps(lines)}")
            else:
                read["lines"] = lines
        for key in ("min", "max"):
            limit = self._number(given, key, at, whole=kind in ("integer", "array"))
            if limit is None:
                continue
            if kind in ("string", "boolean"):
                self.wrong(_inside(at, key), "is only for a number, or for how many of a list")
            elif kind == "array" and limit is not _OPEN and limit < 1:
                self.wrong(_inside(at, key), "must be at least 1; 'required: false' allows none")
            else:
                read[key] = limit
        low, high = read.get("min"), read.get("max")
        if low is None or low is _OPEN:
            return
        if high is not None and high is not _OPEN and low > high:
            self.wrong(_inside(at, "min"), f"is more than 'max': {json.dumps(low)} and {json.dumps(high)}")
        options = read.get("options")
        if kind == "array" and isinstance(options, list) and not read.get("other") and low > len(options):
            self.wrong(
                _inside(at, "min"), f"is more than there are options: {json.dumps(low)} of {len(options)}"
            )

    def _number(self, given: Mapping[Any, Any], key: str, at: str, *, whole: bool) -> Any:
        value = self.look(given.get(key))
        if value is _OPEN or _blank(value):
            return _OPEN if value is _OPEN else None
        kind = "integer" if whole else "number"
        try:
            return _of_type(value, kind)
        except _Bad as bad:
            self.wrong(_inside(at, key), str(bad))
            return _OPEN

    def _format(self, given: Mapping[Any, Any], read: dict[str, Any], at: str) -> None:
        name = self.look(given.get("format"))
        here = _inside(at, "format")
        if name is None:
            return
        if name is _OPEN:
            read["format"] = name
        elif not isinstance(name, str):
            self.wrong(here, f"must be one of {', '.join(FORMATS)}, not {_what_it_is(name)}")
        elif name not in FORMATS:
            if not self._asks_for_a_secret(name, here):
                hint, _ = _did_you_mean(name, FORMATS)
                self.wrong(here, f"{_quoted(name)} isn't one of {', '.join(FORMATS)}.{hint}")
        elif read["type"] not in ("string", _OPEN) or read.get("options") is not None:
            self.wrong(here, "is only for a text without 'options'")
        else:
            read["format"] = name

    def _when(self, given: Mapping[Any, Any], before: Sequence[str], at: str) -> Any:
        when = self.look(given.get("when"))
        here = _inside(at, "when")
        if when is None or when is _OPEN:
            return when
        if not isinstance(when, str):
            self.wrong(here, f"must be an expression, not {_what_it_is(when)}")
            return _OPEN
        try:
            validate_cel_syntax(when, effect_path="")
            names: tuple[str, ...] | None = free_identifiers(when)
        except CelError:
            names = None
        if names is None or _CEL_WORDS.intersection(names):
            self.wrong(here, "can't be read as an expression, such as \"what == 'change'\"")
            return _OPEN
        for name in dict.fromkeys(names):
            if name not in before:
                hint, _ = _did_you_mean(name, before)
                self.wrong(here, f"reads '{name}', which isn't a field before this one.{hint}")
                return _OPEN
        return when

    def _default(self, given: Mapping[Any, Any], read: dict[str, Any], at: str) -> None:
        default = self.look(given.get("default"))
        if _blank(default):
            return
        inside = default if isinstance(default, list) else []
        if any(self.look(item) is _OPEN for item in inside):
            default = _OPEN
        # What it is checked against has to be known.
        if default is _OPEN or _has_open(read):
            read["default"] = _OPEN
            return
        try:
            read["default"] = _given(read, default, self._places)
        except _Bad as bad:
            self.wrong(_inside(at, "default"), str(bad))


def _inside(at: str, key: str) -> str:
    return f"{at}.{key}" if at else key


def _has_open(read: Mapping[str, Any]) -> bool:
    if any(read.get(key) is _OPEN for key in ("type", "options", "other", "order", "min", "max", "format", "required")):
        return True
    return any(option["value"] is _OPEN or option["label"] is _OPEN for option in read.get("options") or [])


def _type_of_options(options: Any) -> Any:
    """What the values of *options* are, ``None`` without any."""
    if options is None or options is _OPEN:
        return options
    types = {_type_of(option["value"]) for option in options if option["value"] is not _OPEN}
    if types == {"integer", "number"}:
        return "number"
    return types.pop() if len(types) == 1 else _OPEN


# --- Answers -------------------------------------------------------------


def check_answer(
    form: Mapping[str, Any], answer: Any, *, places: Places | None = None
) -> tuple[Any, list[Problem]]:
    """The step's value for *answer* to *form* (:attr:`Form.data`), or what is
    wrong with it: one problem for a field."""
    fields = form["fields"]
    if form["single"]:
        values, problems = _values(fields, {"value": answer}, places)
        return values.get("value"), [Problem("", problem.message) for problem in problems]
    if not isinstance(answer, Mapping):
        names = ", ".join(entry["name"] for entry in fields)
        return None, [
            Problem("", f"the answer must have a value for each field ({names}), not be {_what_it_is(answer)}")
        ]
    values, problems = _values(fields, answer, places)
    return values, problems


def default_answer(form: Mapping[str, Any], *, places: Places | None = None) -> tuple[Any, list[Problem]]:
    """The step's value if every default counts."""
    values, problems = _values(form["fields"], {}, places)
    if form["single"]:
        return values.get("value"), [Problem("", problem.message) for problem in problems]
    return values, problems


@dataclass(frozen=True)
class Looked:
    """What there is to say of an answer that somebody still writes."""

    #: The names of the fields that are asked now. One that depends on a wrong answer
    #: isn't among them.
    asked: list[str]
    #: The answer without the fields that aren't asked: what is to be sent.
    answer: Any
    #: One for a field, whose name is in ``at``.
    problems: list[Problem]
    #: Of each field: ``None`` for one that is wrong or isn't asked.
    values: dict[str, Any]


def look_at_answer(form: Mapping[str, Any], answer: Any, *, places: Places | None = None) -> Looked:
    """As :func:`check_answer`, for a form that is being filled in: what was written
    into a field that isn't asked any more isn't a mistake."""
    asked: list[str] = []
    single = form["single"]
    given = {"value": answer} if single else answer
    values, problems = _values(form["fields"], given, places, asked)
    sent = answer if single else {name: value for name, value in answer.items() if name in asked}
    return Looked(asked, sent, problems, values)


def _values(
    fields: Sequence[Mapping[str, Any]],
    answer: Mapping[Any, Any],
    places: Places | None,
    asked: list[str] | None = None,
) -> tuple[dict[str, Any], list[Problem]]:
    """Without *asked*, an answer to a field that isn't asked is a mistake; with it,
    the names of those that are asked are put there."""
    names = [entry["name"] for entry in fields]
    problems: list[Problem] = []
    for name in answer:
        if name not in names:
            shown = name if isinstance(name, str) else _as_text_key(name)
            hint, meant = _did_you_mean(shown, names)
            problems.append(Problem("", f"there is no field {_quoted(shown)}.{hint}", key=shown, meant=meant))
    values: dict[str, Any] = {}
    #: Fields whose answer is wrong: what depends on them isn't judged.
    unsure: set[str] = set()
    for entry in fields:
        name = entry["name"]
        values[name] = None
        when = entry.get("when")
        if when is not None:
            if unsure.intersection(free_identifiers(when)):
                unsure.add(name)
                continue
            shown_now = shows(when, values)
            if shown_now is None:
                problems.append(Problem(name, f"its 'when' gives neither true nor false here: {when}"))
                unsure.add(name)
                continue
            if not shown_now:
                if asked is None and answer.get(name) is not None:
                    problems.append(
                        Problem(name, f"isn't asked here, because its 'when' is false: {when}")
                    )
                    unsure.add(name)
                continue
        if asked is not None:
            asked.append(name)
        try:
            if name in answer:
                values[name] = _given(entry, answer[name], places)
            elif "default" in entry:
                values[name] = _given(entry, entry["default"], places)
            elif entry["required"]:
                raise _Bad(NEEDS_AN_ANSWER)
            else:
                values[name] = _nothing(entry)
        except _Bad as bad:
            problems.append(Problem(name, str(bad)))
            unsure.add(name)
    return values, problems


def answer_of_field(
    entry: Mapping[str, Any], raw: Any, *, places: Places | None = None
) -> tuple[Any, str | None]:
    """The value of the one field *entry* for *raw*, or what is wrong with it."""
    try:
        return _given(entry, raw, places), None
    except _Bad as bad:
        return None, str(bad)


def still_fitting(form: Mapping[str, Any], filled_in: Any, *, places: Places | None = None) -> dict[str, Any]:
    """What the fields of *form* still take of *filled_in*, an answer to it as it was
    before it changed."""
    given = {"value": filled_in} if form["single"] and filled_in is not None else filled_in
    if not isinstance(given, Mapping):
        return {}
    looked = ((it["name"], answer_of_field(it, given[it["name"]], places=places)) for it in form["fields"] if it["name"] in given)
    return {name: value for name, (value, why) in looked if why is None}


def _as_text_key(key: Any) -> str:
    return json.dumps(key) if _type_of(key) is not None or key is None else _what_it_is(key)


def shows(when: str, values: Mapping[str, Any]) -> bool | None:
    """What *when* gives with the *values* of the fields before it, or None if that
    is neither true nor false."""
    try:
        result = evaluate_cel_names(when, values)
    except CelError:
        return None
    return result if isinstance(result, bool) else None


def _without_default(fields: Sequence[Mapping[str, Any]]) -> list[str]:
    """The fields that are asked if every default counts, and have none."""
    values: dict[str, Any] = {}
    without = []
    for entry in fields:
        name, when = entry["name"], entry.get("when")
        values[name] = _OPEN
        if when is _OPEN:
            continue
        if when is not None:
            if any(values[read] is _OPEN for read in free_identifiers(when)):
                continue
            shown_now = shows(when, {read: value for read, value in values.items() if value is not _OPEN})
            if shown_now is None:
                continue
            if not shown_now:
                values[name] = None
                continue
        if "default" in entry:
            values[name] = entry["default"]
        elif entry["required"] is True:
            without.append(name)
        elif entry["required"] is False and entry["type"] is not _OPEN:
            values[name] = _nothing(entry)
    return without


def _nothing(entry: Mapping[str, Any]) -> Any:
    return [] if entry["type"] == "array" else None


def _given(entry: Mapping[str, Any], raw: Any, places: Places | None) -> Any:
    """The value of the field *entry* for *raw*, or :class:`_Bad`."""
    if entry["type"] == "array":
        return _list(entry, raw)
    if _blank(raw):
        if entry["required"]:
            raise _Bad(NEEDS_AN_ANSWER)
        return None
    if entry.get("options") is not None:
        value = _of_options(entry, raw, entry["type"])
    else:
        value = _of_type(raw, entry["type"])
    if entry["type"] in ("integer", "number"):
        if "min" in entry and value < entry["min"]:
            raise _Bad(f"must be at least {json.dumps(entry['min'])}, not {json.dumps(value)}")
        if "max" in entry and value > entry["max"]:
            raise _Bad(f"must be at most {json.dumps(entry['max'])}, not {json.dumps(value)}")
    if "format" in entry:
        return _formatted(entry["format"], value, places)
    return value


def _list(entry: Mapping[str, Any], raw: Any) -> list[Any]:
    options = entry.get("options")
    kind = _type_of_options(options)
    if isinstance(raw, str):
        whole = _find(options, raw, kind) if options is not None else None
        raw = [whole["value"]] if whole is not None else _split(raw)
    elif raw is None:
        raw = []
    elif not isinstance(raw, list):
        raise _Bad(f"must be a list, not {_what_it_is(raw)}")
    values: list[Any] = []
    for index, item in enumerate(raw):
        try:
            if _blank(item):
                raise _Bad("is empty")
            if options is not None:
                value = _of_options(entry, item, kind)
                if any(_same(value, earlier) for earlier in values):
                    raise _Bad(f"{_shown(value)} is there twice")
            elif _type_of(item) is None:
                raise _Bad(f"must be a text, a number, true or false, not {_what_it_is(item)}")
            elif isinstance(item, float) and not math.isfinite(item):
                raise _Bad("must be a number that has an end")
            else:
                value = item
        except _Bad as bad:
            raise _Bad(f"entry {index + 1}: {bad}") from None
        values.append(value)
    if options is not None and not entry.get("order"):
        place = [next((i for i, o in enumerate(options) if _same(o["value"], v)), len(options)) for v in values]
        values = [value for _, value in sorted(zip(place, values, strict=True), key=lambda pair: pair[0])]
    if not values:
        if entry["required"]:
            raise _Bad(NEEDS_AN_ANSWER)
        return values
    if "min" in entry and len(values) < entry["min"]:
        raise _Bad(f"needs at least {json.dumps(entry['min'])}, not {len(values)}")
    if "max" in entry and len(values) > entry["max"]:
        raise _Bad(f"takes at most {json.dumps(entry['max'])}, not {len(values)}")
    return values


def _split(raw: str) -> list[Any]:
    """The list that a text stands for: JSON, or ``New, Fixed``."""
    if raw.strip().startswith("["):
        try:
            found = _coerce(raw, "array")
        except (ValueError, RecursionError):
            found = None
        if not isinstance(found, list):
            raise _Bad(f"{_quoted(raw)} isn't a list")
        return found
    return [part.strip() for part in raw.split(",") if part.strip()]


def _same(left: Any, right: Any) -> bool:
    """``1``, ``1.0`` and ``true`` are three values."""
    return _type_of(left) == _type_of(right) and bool(left == right)


def _of_options(entry: Mapping[str, Any], raw: Any, kind: str) -> Any:
    options = entry["options"]
    found = _find(options, raw, kind)
    if found is not None:
        return found["value"]
    if entry.get("other"):
        return _of_type(raw, kind)
    if not isinstance(raw, str):
        _of_type(raw, kind)
    named = ", ".join(_shown(option["value"]) for option in options[:_NAMED_OPTIONS])
    if len(options) > _NAMED_OPTIONS:
        named += f" and {len(options) - _NAMED_OPTIONS} more"
    hint = ""
    if isinstance(raw, str) and kind == "string":
        hint, _ = _did_you_mean(raw, [option["value"] for option in options])
        hint = hint.rstrip()
    raise _Bad(f"{_shown(raw)} isn't one of the options ({named}).{hint}")


def _find(options: Sequence[Mapping[str, Any]], raw: Any, kind: Any) -> Mapping[str, Any] | None:
    """The option that *raw* names: by its value, else by its label."""
    for option in options:
        if _same(option["value"], raw):
            return option
    if not isinstance(raw, str):
        numbers = [o for o in options if _type_of(o["value"]) in ("integer", "number")]
        if _type_of(raw) in ("integer", "number"):
            return next((option for option in numbers if option["value"] == raw), None)
        return None
    text = raw.strip()
    if kind != "string":
        try:
            value = _of_type(raw, kind)
        except _Bad:
            pass
        else:
            by_value = _find(options, value, kind)
            if by_value is not None:
                return by_value
    lowered = text.lower()
    for matches in (
        lambda option: option["value"] == text,
        lambda option: option["label"] == text,
        lambda option: as_text(option["value"]).lower() == lowered,
        lambda option: option["label"].lower() == lowered,
    ):
        for option in options:
            if matches(option):
                return option
    return None


def _of_type(raw: Any, kind: str) -> Any:
    """*raw* as a value of *kind*; a text is read as an input of a run is."""
    if kind == "string":
        if not isinstance(raw, str):
            raise _Bad(_not_a_text(raw))
        return raw
    wanted = {"integer": "a whole number", "number": "a number", "boolean": "true or false"}[kind]
    value = raw
    if isinstance(raw, str):
        try:
            value = _coerce(raw, kind)
        except (ValueError, OverflowError):
            raise _Bad(f"must be {wanted}, not {_quoted(raw)}") from None
    fits = _type_of(value) == kind or (kind == "number" and _type_of(value) == "integer")
    if not fits:
        shown = json.dumps(value) if isinstance(value, float) and math.isfinite(value) else _what_it_is(value)
        raise _Bad(f"must be {wanted}, not {shown}")
    if isinstance(value, float) and not math.isfinite(value):
        raise _Bad("must be a number that has an end")
    return value


def _formatted(name: str, value: str, places: Places | None) -> str:
    if name in ("file", "folder"):
        return _existing(name, value, places)
    text = value.strip()
    if name == "date" and _is_date(text):
        return text
    if name == "time" and _is_time(text):
        return text
    if name == "date-time" and text[10:11] in ("T", " ") and _is_date(text[:10]) and _is_time(text[11:]):
        return f"{text[:10]}T{text[11:]}"
    example = {
        "date": "a date, such as 2026-12-30",
        "time": "a time, such as 14:30",
        "date-time": "a date and a time, such as 2026-12-30T14:30",
    }[name]
    raise _Bad(f"must be {example}, not {_quoted(value)}")


def _is_date(text: str) -> bool:
    found = _DATE.fullmatch(text)
    if found is None:
        return False
    try:
        date(*(int(part) for part in found.groups()))
    except ValueError:
        return False
    return True


def _is_time(text: str) -> bool:
    found = _TIME.fullmatch(text)
    return found is not None and int(found[1]) < 24 and int(found[2]) < 60


def _existing(name: str, value: str, places: Places | None) -> str:
    if places is None:
        return value
    path = value
    if value.startswith("~/"):
        home = places.home()
        if home is None:
            raise _Bad(f"{_quoted(value)} is in the home folder, and there is none")
        path = f"{home.rstrip('/')}/{value[2:]}"
    found = places.kind(path)
    if found is None:
        raise _Bad(f"there is no {name} {_quoted(value)}")
    if found != name:
        raise _Bad(f"{_quoted(value)} is a {found}, not a {name}")
    return path
