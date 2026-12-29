"""A step that asks a person, and goes on with the answer.

``circuitry.ask`` has the form, its check and its answers. The step's effect
calls :meth:`AskPlugin.answer`, with the step's name and what the run knows of
its answers, instead of :meth:`AskPlugin.execute`.
"""

from __future__ import annotations

import os.path
from collections.abc import Callable, Mapping
from dataclasses import dataclass, replace
from datetime import datetime, timezone
from typing import Any, Literal

from ..ask.form import FORMATS, MAX_FIELDS, MAX_LINES, MAX_OPTIONS, TYPES, joined
from ..ask.sources import Answer, value_of
from ..ask.step import form_of_run
from ..ask.waiting import Question
from ..preflight import CheckResult
from .base import ToolResult
from .tool_params import OneOf, Param, ToolParams, When

#: What an entry of `options` can have.
_OPTION = (
    Param("value", "any", "What the answer is when this one is chosen: a text, a number, or true or false.", needed=True),
    Param("label", "text", "What the person sees.", default_about="the `value`"),
    Param("description", "text", "A sentence that says more about it."),
    Param("preview", "text", "A longer text to look at before choosing, over several lines."),
)

#: What a field can have, in `fields.<name>` or beside `question`.
_FIELD = (
    Param("type", "text", "What kind of value the answer is. `array` is a list, for more than one answer.", values=TYPES, default_about="the type of the `options`, else `string`"),
    Param("options", "list", f"What to choose from, 1 to {MAX_OPTIONS}: each a value, or a mapping that says more about it. All values have to be of one type. Put quotes around `yes`, `no`, `on` and `off`: YAML reads them as true and false.", each=_OPTION),
    Param("other", "bool", "Allows an answer of one's own, too.", default=False, text_too=False, only_with=When("options")),
    Param("order", "bool", "Keeps the order in which the person puts the `options`. Without it, the answer has them in the order of the list. It needs `options`.", default=False, text_too=False, only_with=When("type", ("array",))),
    Param("lines", "int", f"How many lines there are to write a text in, 1 to {MAX_LINES}. Not with `options`."),
    Param("min", "number", "The least that a number can be, or the fewest entries of an `array`."),
    Param("max", "number", "The most that a number can be, or the most entries of an `array`."),
    Param("format", "text", "What a text has to be: a `date` (`2026-12-30`), a `time` (`14:30`), a `date-time` (`2026-12-30T14:30`), or the path of a `file` or a `folder` that is there. A path starts in the folder that the run works in, or with `~/`. Not with `options`.", values=FORMATS),
    Param("default", "any", "The answer when nobody gives one. It has to be one that the field takes."),
    Param("required", "bool", "Whether there has to be an answer. With `false`, no answer is `null`, or `[]` for an `array`.", default=True, text_too=False),
)

PARAMS = ToolParams(
    group="Programs, agents and other tools",
    about="Asks a question, answered from a file, over stdin or with its default.",
    takes=(
        Param("question", "text", "What to ask. The answer is the value of the step."),
        Param(
            "fields",
            "mapping",
            f"A form with 1 to {MAX_FIELDS} fields. The value of the step has the answer to each one under its name.",
            each=(
                Param("question", "text", "What to ask.", default_about="the field's name"),
                *_FIELD,
                Param("when", "text", "An expression in CEL that reads the fields before this one by their names, such as `what == 'change'`. When it is false, the field isn't asked, and its answer is `null`.", default_about="it is always asked"),
                Param("page", "text", "The name of the page that the field is on, for a form with several pages."),
            ),
        ),
        Param("title", "text", "One line above the form.", default_about="the `question`, or the name of the step"),
        Param("details", "text", "A text to read before answering, over several lines."),
        Param("countdown", "text | bool", "How long to wait for a person before the defaults count: `90s`, `20m`, `2h`, `1h30m`, `1d`, or `true` for an hour. It does nothing yet, because a run can't wait for a person yet.", default=False),
        *(param if param.only_with else replace(param, only_with=When("question")) for param in _FIELD),
    ),
    one_of=(OneOf(("question", "fields")),),
    setup="A run can't wait for a person yet: give the answers with `--answers`, or take the defaults with `--no-ask`. A plan that a model makes during a run can only ask where the document says `allow_tools: [ask]`.",
    electricity=True,
    example="""
- type: tool
  name: publish
  provider: ask
  params:
    question: Publish these notes?
    options: [publish, stop]
    default: stop
""",
)


class _RunPlaces:
    """The files of this computer, from the folder that the run works in."""

    def kind(self, path: str) -> Literal["file", "folder"] | None:
        if "\0" in path or not os.path.exists(path):
            return None
        return "folder" if os.path.isdir(path) else "file"

    def home(self) -> str | None:
        home = os.path.expanduser("~")
        return None if home == "~" else home


@dataclass(frozen=True)
class AskPlugin:
    name: str = "ask"

    def answer(
        self,
        *,
        params: Mapping[str, Any],
        step: str,
        by_model: bool,
        take: Callable[[Question], Answer | None],
        on_open: Callable[[dict[str, Any]], None],
    ) -> tuple[ToolResult, dict[str, Any]]:
        """The step's result, and what goes on record of the question. *take* gives
        the answer that the run has for it; it isn't called for a wrong form.
        *on_open* gets the record as it is while a person is waited for."""
        places = _RunPlaces()
        reading = form_of_run(params, step=step, places=places)
        if reading.form is None:
            raise ValueError(joined(p.sentence("params") for p in reading.problems))
        question = Question(reading.form, places=places, by_model=by_model, on_open=on_open)
        answer = take(question)
        value = value_of(reading.form, answer, places=places)
        assert answer is not None
        answered_at = datetime.now(timezone.utc).isoformat()
        waited = answer.waited
        record = {
            **({} if waited is None else waited.record),
            "answered_at": answered_at,
            "from": answer.source,
            "waited_ms": 0 if waited is None else waited.waited_ms,
        }
        return ToolResult(value=value, raw={}), record

    def execute(self, *, params: dict[str, Any], timeout_seconds: int = 300) -> ToolResult:
        del params, timeout_seconds
        raise RuntimeError("ask: the question is asked by its step.")

    def check(self) -> CheckResult:
        return CheckResult(ok=True, missing=[])
