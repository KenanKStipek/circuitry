"""A step that asks a person, and goes on with the answer.

``circuitry.ask`` has the form, its check and its answers. The step's effect
calls :meth:`AskPlugin.answer`, with the step's name and what the run knows of
its answers, instead of :meth:`AskPlugin.execute`.
"""

from __future__ import annotations

from collections.abc import Callable, Mapping
from dataclasses import dataclass, replace
from datetime import datetime, timezone
from typing import Any

from ..ask.form import FORMATS, MAX_FIELDS, MAX_LINES, MAX_OPTIONS, TYPES, joined
from ..ask.sources import Answer, PlacesOfRun, value_of
from ..ask.step import form_of_run
from ..ask.waiting import Question
from ..core.cel_eval import evaluate_cel_names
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
    Param("other", "bool", "Allows an answer of one's own, too.", default=False, text_too=False, only_with=When("options", refused=True)),
    Param("order", "bool", "Keeps the order in which the person puts the `options`. Without it, the answer has them in the order of the list. It needs `options`.", default=False, text_too=False, only_with=When("type", ("array",), refused=True)),
    Param("lines", "int", f"How many lines there are to write a text in, 1 to {MAX_LINES}. Not with `options`."),
    Param("min", "number", "The least that a number can be, or the fewest entries of an `array`."),
    Param("max", "number", "The most that a number can be, or the most entries of an `array`."),
    Param("format", "text", "What a text has to be: a `date` (`2026-12-30`), a `time` (`14:30`), a `date-time` (`2026-12-30T14:30`), or the path of a `file` or a `folder` that is there. A path starts in the folder that the run works in, or with `~/`. Not with `options`.", values=FORMATS),
    Param("default", "any", "The answer when nobody gives one. It has to be one that the field takes."),
    Param("required", "bool", "Whether there has to be an answer. With `false`, no answer is `null`, or `[]` for an `array`.", default=True, text_too=False),
)

PARAMS = ToolParams(
    group="Programs, agents and other tools",
    about="Asks a person a question, and waits for the answer.",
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
        Param("countdown", "text | bool", "How long to wait for a person before the defaults count: `90s`, `20m`, `2h`, `1h30m`, `1d`, or `true` for an hour. Without it, the run waits as long as it takes.", default=False),
        *(param if param.only_with else replace(param, only_with=When("question", refused=True)) for param in _FIELD),
    ),
    one_of=(OneOf(("question", "fields")),),
    setup="You answer in the terminal that the run was started in, or with `cof answer` from another one. `--answers` takes the answers from a file, and `--no-ask` the defaults. A plan that a model makes during a run can only ask where the document says `allow_tools: [ask]`.",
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


def _warn_of_conditions(form: Mapping[str, Any], value: Any, where: str) -> None:
    """Says which ``when`` of the answered *form* will be an error. Not before: a
    form that is being filled in evaluates them with every key."""
    for entry in form["fields"]:
        if entry.get("when") is not None:
            evaluate_cel_names(
                entry["when"], value, where=f"'when' of field '{entry['name']}' of {where}"
            )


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
        where: str = "",
    ) -> tuple[ToolResult, dict[str, Any]]:
        """The step's result, and what goes on record of the question. *take* gives
        the answer that the run has for it; it isn't called for a wrong form.
        *on_open* gets the record as it is while a person is waited for. *where*
        names the step in a warning about the ``when`` of a field."""
        places = PlacesOfRun()
        reading = form_of_run(params, step=step, places=places)
        if reading.form is None:
            raise ValueError(joined(p.sentence("params") for p in reading.problems))
        question = Question(reading.form, places=places, by_model=by_model, on_open=on_open)
        answer = take(question)
        value = value_of(reading.form, answer, places=places)
        assert answer is not None
        _warn_of_conditions(reading.form.data, value, where)
        waited = answer.waited
        answered_at = datetime.now(timezone.utc).isoformat()
        if waited is not None and waited.answered_at is not None:
            answered_at = waited.answered_at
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
